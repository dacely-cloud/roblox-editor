#import <Foundation/Foundation.h>

extern void roblox_editor_ios_init_bridge(void);
extern int roblox_editor_ios_main(void);

int main(int argc, char *argv[]) {
    (void)argc;
    (void)argv;
    @autoreleasepool {
        roblox_editor_ios_init_bridge();
        // winit 0.30 invokes UIApplicationMain inside EventLoop::run_app.
        return roblox_editor_ios_main();
    }
}
