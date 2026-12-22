#import <Foundation/Foundation.h>

void polar_autorelease_call(void (*job)(void *), void *data) {
    @autoreleasepool { job(data); }
}
