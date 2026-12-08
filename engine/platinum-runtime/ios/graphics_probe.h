#import <Foundation/Foundation.h>
@class CAMetalLayer;
NS_ASSUME_NONNULL_BEGIN
/// Runs a single bounded fixture batch on the caller's worker queue.
/// No UIKit/game/runtime state; result contains per-kernel numeric comparison.
NSDictionary *PlatinumGraphicsFixtureRun(void);
/// Main-queue asynchronous native attachment ownership exercise. Completion
/// is called once, after all submitted commands have retired.
void PlatinumGraphicsOwnershipRun(CAMetalLayer *layer,BOOL (^allowed)(void),void (^completion)(NSDictionary *));
NS_ASSUME_NONNULL_END
