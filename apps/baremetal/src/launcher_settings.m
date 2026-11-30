#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

static BOOL runTask(NSString *path, NSArray<NSString *> *arguments, NSError **error) {
    NSTask *task = [NSTask new];
    task.executableURL = [NSURL fileURLWithPath:path];
    task.arguments = arguments;
    if (![task launchAndReturnError:error]) return NO;
    [task waitUntilExit];
    return task.terminationStatus == 0;
}

// Scale the entire image into a transparent square, preserving its aspect ratio.
static CGImageRef renderIcon(CGImageRef source, size_t pixels) {
    CGColorSpaceRef colorSpace = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef context = CGBitmapContextCreate(NULL, pixels, pixels, 8, 0, colorSpace,
                                                 (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
    CGColorSpaceRelease(colorSpace);
    if (!context) return NULL;
    CGFloat width = CGImageGetWidth(source);
    CGFloat height = CGImageGetHeight(source);
    CGFloat scale = pixels / MAX(width, height);
    width *= scale;
    height *= scale;
    CGContextSetInterpolationQuality(context, kCGInterpolationHigh);
    CGContextDrawImage(context, CGRectMake((pixels - width) / 2, (pixels - height) / 2,
                                           width, height), source);
    CGImageRef image = CGBitmapContextCreateImage(context);
    CGContextRelease(context);
    return image;
}

static BOOL writePNG(CGImageRef source, size_t pixels, NSURL *url) {
    CGImageRef image = renderIcon(source, pixels);
    if (!image) return NO;
    CGImageDestinationRef output = CGImageDestinationCreateWithURL((__bridge CFURLRef)url,
                                                                   CFSTR("public.png"), 1, NULL);
    BOOL written = NO;
    if (output) {
        CGImageDestinationAddImage(output, image, NULL);
        written = CGImageDestinationFinalize(output);
        CFRelease(output);
    }
    CGImageRelease(image);
    return written;
}

static BOOL prepareIcon(NSURL *input, NSURL *output, NSError **error) {
    CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)input, NULL);
    if (!source) return NO;
    NSString *type = (__bridge NSString *)CGImageSourceGetType(source);
    if ([type isEqualToString:@"com.apple.icns"]) {
        CGImageRef image = CGImageSourceCreateImageAtIndex(source, 0, NULL);
        CFRelease(source);
        if (!image) return NO;
        CGImageRelease(image);
        return [[NSFileManager defaultManager] copyItemAtURL:input toURL:output error:error];
    }
    if (![type isEqualToString:@"public.png"]) {
        CFRelease(source);
        return NO;
    }
    NSDictionary *options = @{
        (__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
        (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @1024
    };
    CGImageRef thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0,
                                                               (__bridge CFDictionaryRef)options);
    CFRelease(source);
    if (!thumbnail) return NO;

    NSURL *iconset = [[output URLByDeletingPathExtension] URLByAppendingPathExtension:@"iconset"];
    NSFileManager *files = [NSFileManager defaultManager];
    BOOL written = [files createDirectoryAtURL:iconset withIntermediateDirectories:NO
                                    attributes:nil error:error];
    if (written) {
        for (NSNumber *size in @[@16, @32, @128, @256, @512]) {
            NSUInteger pixels = size.unsignedIntegerValue;
            NSString *name = [NSString stringWithFormat:@"icon_%lux%lu", pixels, pixels];
            if (!writePNG(thumbnail, pixels, [iconset URLByAppendingPathComponent:
                                                  [name stringByAppendingString:@".png"]]) ||
                !writePNG(thumbnail, pixels * 2, [iconset URLByAppendingPathComponent:
                                                      [name stringByAppendingString:@"@2x.png"]])) {
                written = NO;
                break;
            }
        }
        if (written) {
            written = runTask(@"/usr/bin/iconutil", @[@"-c", @"icns", @"-o", output.path,
                                                      iconset.path], error);
        }
        [files removeItemAtURL:iconset error:nil];
    }
    CGImageRelease(thumbnail);
    return written;
}

@interface LauncherSettings : NSObject <NSApplicationDelegate, NSWindowDelegate>
@property(strong) NSWindow *window;
@property(strong) NSImageView *preview;
@property(strong) NSTextField *iconStatus;
@property(strong) NSButton *restoreButton;
@property(strong) NSButton *applyButton;
@property(copy) NSString *savedIcon;
@property(copy) NSString *script;
@property(copy) NSString *binary;
@property(copy) NSString *version;
@property(copy) NSString *revision;
@property(copy) NSString *revisionLabel;
@property(strong) NSData *pendingIcon;
- (void)showSettings:(id)sender;
@end

static NSURL *iconScratchDirectory(void) {
    NSString *path = [NSTemporaryDirectory() stringByAppendingPathComponent:@"baremetal-icon.XXXXXX"];
    char *temporary = strdup(path.fileSystemRepresentation);
    char *directory = temporary ? mkdtemp(temporary) : NULL;
    NSURL *url = directory ? [NSURL fileURLWithFileSystemRepresentation:directory
                                                            isDirectory:YES relativeToURL:nil] : nil;
    free(temporary);
    return url;
}

static NSTextField *detailLabel(NSString *text) {
    NSTextField *label = [NSTextField wrappingLabelWithString:text];
    label.textColor = NSColor.secondaryLabelColor;
    return label;
}

static NSView *settingsSection(NSArray<NSView *> *rows) {
    NSView *view = [NSView new];
    NSStackView *stack = [NSStackView stackViewWithViews:rows];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeLeading;
    stack.spacing = 12;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [view addSubview:stack];
    [NSLayoutConstraint activateConstraints:@[
        [stack.topAnchor constraintEqualToAnchor:view.topAnchor constant:24],
        [stack.leadingAnchor constraintEqualToAnchor:view.leadingAnchor constant:24],
        [stack.trailingAnchor constraintEqualToAnchor:view.trailingAnchor constant:-24],
        [stack.bottomAnchor constraintLessThanOrEqualToAnchor:view.bottomAnchor constant:-24],
    ]];
    return view;
}

static NSTabViewItem *settingsTab(NSString *identifier, NSString *title, NSString *symbol,
                                  NSView *content) {
    NSViewController *controller = [NSViewController new];
    controller.view = content;
    NSTabViewItem *item = [NSTabViewItem tabViewItemWithViewController:controller];
    item.identifier = identifier;
    item.label = title;
    item.image = [NSImage imageWithSystemSymbolName:symbol accessibilityDescription:title];
    return item;
}

static void openProjectPage(NSString *path) {
    NSString *url = [@"https://github.com/BareMetalVI/BareMetalVI/" stringByAppendingString:path];
    [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:url]];
}

@implementation LauncherSettings

- (void)displayIcon:(NSImage *)image {
    self.preview.image = image ?: [NSWorkspace.sharedWorkspace iconForContentType:UTTypeApplicationBundle];
    self.iconStatus.stringValue = image ? @"Custom icon" : @"Default icon";
    self.restoreButton.enabled = image != nil;
}

- (void)showError:(NSString *)message details:(NSString *)details {
    NSAlert *alert = [NSAlert new];
    alert.alertStyle = NSAlertStyleWarning;
    alert.messageText = message;
    alert.informativeText = details;
    [alert beginSheetModalForWindow:self.window completionHandler:nil];
}

- (void)chooseIcon:(id)sender {
    (void)sender;
    NSOpenPanel *picker = [NSOpenPanel openPanel];
    picker.title = @"Choose an App Icon";
    picker.prompt = @"Import";
    picker.allowedContentTypes = @[UTTypePNG, [UTType typeWithIdentifier:@"com.apple.icns"]];
    [picker beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse response) {
        if (response != NSModalResponseOK) return;
        NSURL *directory = iconScratchDirectory();
        NSURL *candidate = [directory URLByAppendingPathComponent:@"AppIcon.icns"];
        NSError *error = nil;
        NSData *data = candidate && prepareIcon(picker.URL, candidate, &error)
            ? [NSData dataWithContentsOfURL:candidate options:0 error:&error] : nil;
        if (directory) [[NSFileManager defaultManager] removeItemAtURL:directory error:nil];
        if (!data) {
            [self showError:@"Couldn’t import the icon"
                    details:error.localizedDescription ?: @"Choose a readable PNG or ICNS image."];
            return;
        }
        NSImage *image = [[NSImage alloc] initWithData:data];
        if (!image.isValid) {
            [self showError:@"Couldn’t preview the icon" details:@"Choose a readable PNG or ICNS image."];
            return;
        }
        self.pendingIcon = data;
        [self displayIcon:image];
        self.applyButton.enabled = YES;
    }];
}

- (void)restoreIcon:(id)sender {
    (void)sender;
    self.pendingIcon = nil;
    [self displayIcon:nil];
    self.applyButton.enabled = [[NSFileManager defaultManager] fileExistsAtPath:self.savedIcon];
}

- (void)applySettings:(id)sender {
    (void)sender;
    NSError *error = nil;
    NSURL *directory = self.pendingIcon ? iconScratchDirectory() : nil;
    NSURL *candidate = [directory URLByAppendingPathComponent:@"AppIcon.icns"];
    BOOL prepared = !self.pendingIcon ||
        (candidate && [self.pendingIcon writeToURL:candidate options:NSDataWritingAtomic error:&error]);
    BOOL applied = prepared && runTask(@"/bin/bash", @[self.script, @"--apply-icon",
                                           candidate.path ?: @"", self.binary], &error);
    if (directory) [[NSFileManager defaultManager] removeItemAtURL:directory error:nil];
    if (!applied) {
        [self showError:@"Couldn’t apply the icon"
                details:error.localizedDescription ?: @"Check that the launcher can write to the app bundle and your Application Support folder."];
        return;
    }
    self.applyButton.enabled = NO;
    self.iconStatus.stringValue = self.pendingIcon ? @"Custom icon saved" : @"Default icon restored";
#ifdef BAREMETAL_EMBEDDED_SETTINGS
    NSApp.applicationIconImage = self.pendingIcon ? [[NSImage alloc] initWithData:self.pendingIcon]
        : [NSWorkspace.sharedWorkspace iconForContentType:UTTypeApplicationBundle];
#endif
}

- (NSView *)iconSettings {
    self.preview = [NSImageView new];
    self.preview.imageScaling = NSImageScaleProportionallyUpOrDown;
    [self.preview setAccessibilityLabel:@"App icon preview"];
    [self.preview.widthAnchor constraintEqualToConstant:72].active = YES;
    [self.preview.heightAnchor constraintEqualToConstant:72].active = YES;
    self.iconStatus = [NSTextField labelWithString:@""];
    NSButton *choose = [NSButton buttonWithTitle:@"Import PNG or ICNS…" target:self
                                          action:@selector(chooseIcon:)];
    self.restoreButton = [NSButton buttonWithTitle:@"Restore Default" target:self
                                           action:@selector(restoreIcon:)];
    NSStackView *actions = [NSStackView stackViewWithViews:@[choose, self.restoreButton]];
    actions.spacing = 8;
    NSStackView *iconDetails = [NSStackView stackViewWithViews:@[self.iconStatus, actions]];
    iconDetails.orientation = NSUserInterfaceLayoutOrientationVertical;
    iconDetails.alignment = NSLayoutAttributeLeading;
    iconDetails.spacing = 6;
    NSStackView *iconRow = [NSStackView stackViewWithViews:@[self.preview, iconDetails]];
    iconRow.spacing = 14;

    self.applyButton = [NSButton buttonWithTitle:@"Apply" target:self action:@selector(applySettings:)];
    self.applyButton.keyEquivalent = @"\r";
    self.applyButton.enabled = NO;
    [self displayIcon:[[NSImage alloc] initWithContentsOfFile:self.savedIcon]];
    self.restoreButton.enabled = [[NSFileManager defaultManager] fileExistsAtPath:self.savedIcon];
    return settingsSection(@[iconRow, detailLabel(@"Applies to the Dock and Finder."), self.applyButton]);
}

- (NSView *)hudSettings {
    // Keep the HUD controls in this section so they can share the same window.
    return settingsSection(@[
        [NSTextField labelWithString:@"Performance overlay"],
        detailLabel(@"Shows FPS, CPU usage and memory while the game is running."),
        detailLabel(@"To enable it for a launch, set BAREMETAL_STATS_HUD=1."),
    ]);
}

- (NSString *)versionInfo {
    NSOperatingSystemVersion system = NSProcessInfo.processInfo.operatingSystemVersion;
    return [NSString stringWithFormat:@"BareMetalVI %@\n%@: %@\nmacOS %ld.%ld.%ld",
            self.version.length ? self.version : @"(host not built)", self.revisionLabel,
            self.revision.length ? self.revision : @"Unavailable",
            system.majorVersion, system.minorVersion, system.patchVersion];
}

- (void)copyVersionInfo:(id)sender {
    (void)sender;
    NSPasteboard *pasteboard = NSPasteboard.generalPasteboard;
    [pasteboard clearContents];
    [pasteboard setString:self.versionInfo forType:NSPasteboardTypeString];
}

- (NSView *)versionSettings {
    NSTextField *version = [NSTextField wrappingLabelWithString:self.versionInfo];
    version.selectable = YES;
    NSButton *copy = [NSButton buttonWithTitle:@"Copy Version Info" target:self
                                        action:@selector(copyVersionInfo:)];
    return settingsSection(@[version, copy]);
}

- (void)openContributors:(id)sender {
    (void)sender;
    openProjectPage(@"graphs/contributors");
}

- (void)openLicense:(id)sender {
    (void)sender;
    openProjectPage(@"blob/dev/LICENSE");
}

- (NSView *)creditsSettings {
    NSButton *contributors = [NSButton buttonWithTitle:@"Contributors on GitHub" target:self
                                                action:@selector(openContributors:)];
    NSButton *license = [NSButton buttonWithTitle:@"GPL-3.0 License" target:self
                                           action:@selector(openLicense:)];
    NSStackView *links = [NSStackView stackViewWithViews:@[contributors, license]];
    links.spacing = 8;
    return settingsSection(@[
        [NSTextField labelWithString:@"BareMetalVI"],
        detailLabel(@"Developed by Lakshan Sivakumar and the BareMetalVI contributors."),
        detailLabel(@"Based on VIctory by Marvisak and contributors, and VIctory for macOS by Pragyaan Gaur and contributors."),
        links,
    ]);
}

- (void)showSettings:(id)sender {
    (void)sender;
    if (self.window) {
        [self.window makeKeyAndOrderFront:nil];
        return;
    }
    NSTabViewController *tabs = [NSTabViewController new];
    tabs.tabStyle = NSTabViewControllerTabStyleToolbar;
    tabs.canPropagateSelectedChildViewControllerTitle = NO;
    tabs.tabViewItems = @[
        settingsTab(@"icon", @"Icon", @"app", self.iconSettings),
        settingsTab(@"hud", @"HUD", @"gauge.with.dots.needle.67percent", self.hudSettings),
        settingsTab(@"version", @"Version", @"info.circle", self.versionSettings),
        settingsTab(@"credits", @"Credits", @"person.2", self.creditsSettings),
    ];

    self.window = [NSWindow windowWithContentViewController:tabs];
    self.window.title = @"BareMetalVI Settings";
    self.window.styleMask = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable;
    self.window.toolbarStyle = NSWindowToolbarStylePreference;
    self.window.releasedWhenClosed = NO;
    self.window.collectionBehavior = NSWindowCollectionBehaviorMoveToActiveSpace |
        NSWindowCollectionBehaviorFullScreenAuxiliary;
    self.window.delegate = self;
    [self.window setContentSize:NSMakeSize(510, 214)];
    [self.window center];
    [self.window makeKeyAndOrderFront:nil];
}

- (void)windowWillClose:(NSNotification *)notification {
    (void)notification;
    self.pendingIcon = nil;
    self.window = nil;
}

static void addSettingsItem(NSMenu *menu, LauncherSettings *settings) {
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:@"Settings…"
                                                 action:@selector(showSettings:) keyEquivalent:@","];
    item.target = settings;
    [menu addItem:item];
    [menu addItem:NSMenuItem.separatorItem];
}

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    (void)notification;
    NSMenu *menuBar = [NSMenu new];
    NSMenuItem *appItem = [NSMenuItem new];
    NSMenu *appMenu = [NSMenu new];
    [menuBar addItem:appItem];
    appItem.submenu = appMenu;
    addSettingsItem(appMenu, self);
    [appMenu addItemWithTitle:@"Quit BareMetalVI Settings" action:@selector(terminate:)
                keyEquivalent:@"q"];
    NSApp.mainMenu = menuBar;
    [self showSettings:nil];
    [NSApp activate];
}

- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)application {
    (void)application;
    return YES;
}

@end

#ifdef BAREMETAL_EMBEDDED_SETTINGS
void bm_settings_add_menu_item(NSMenu *menu, const char *version, const char *revision) {
    NSDictionary<NSString *, NSString *> *environment = NSProcessInfo.processInfo.environment;
    NSString *script = environment[@"BAREMETAL_SETTINGS_SCRIPT"];
    NSString *binary = environment[@"BAREMETAL_SETTINGS_BINARY"];
    NSString *savedIcon = environment[@"BAREMETAL_SETTINGS_ICON_PATH"];
    if (!script.length || !binary.length || !savedIcon.length) return;
    // NSMenuItem does not retain its target. One controller serves the application menu.
    static LauncherSettings *settings;
    settings = [LauncherSettings new];
    settings.savedIcon = savedIcon;
    settings.script = script;
    settings.binary = binary;
    settings.version = @(version);
    settings.revision = @(revision);
    settings.revisionLabel = @"Build commit";
    addSettingsItem(menu, settings);
}
#else
int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc == 4 && strcmp(argv[1], "--convert-icon") == 0) {
            NSURL *input = [NSURL fileURLWithPath:@(argv[2])];
            NSURL *output = [NSURL fileURLWithPath:@(argv[3])];
            return prepareIcon(input, output, NULL) ? 0 : 1;
        }
        if (argc != 6) return 2;
        __attribute__((objc_precise_lifetime)) LauncherSettings *settings = [LauncherSettings new];
        settings.savedIcon = @(argv[1]);
        settings.script = @(argv[2]);
        settings.binary = @(argv[3]);
        settings.version = @(argv[4]);
        settings.revision = @(argv[5]);
        settings.revisionLabel = @"Launcher checkout";
        NSApplication *application = [NSApplication sharedApplication];
        application.delegate = settings;
        [application setActivationPolicy:NSApplicationActivationPolicyRegular];
        [application run];
    }
    return 0;
}
#endif
