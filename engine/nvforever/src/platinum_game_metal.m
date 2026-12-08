#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <stdatomic.h>
#import <stdint.h>
#import <string.h>
#import <dispatch/dispatch.h>
// Actual user-owned game mesh/texture upload diagnostic. No renderer takeover.
enum { MaxMips=15, MaxBatch=4*1024*1024 };
typedef struct {uint32_t width,height;size_t offset,row,bytes;} PGMip;
@interface PGUpload : NSObject {
@public
    atomic_int status;
    id<MTLCommandQueue> queue;
    id<MTLBuffer> source,destination,readback;
    id<MTLTexture> texture;
    NSUInteger bytes,levels;
    NSUInteger offsets[MaxMips],rows[MaxMips],widths[MaxMips],heights[MaxMips];
}
@end
@implementation PGUpload
@end
static id<MTLDevice> Device(void){
    static id<MTLDevice> device;static dispatch_once_t once;
    dispatch_once(&once,^{device=MTLCreateSystemDefaultDevice();});return device;
}
static id<MTLCommandQueue> Queue(void){
    static id<MTLCommandQueue> queue;static dispatch_once_t once;
    dispatch_once(&once,^{queue=[Device() newCommandQueue];});return queue;
}
void *platinum_game_mesh_allocate(const uint8_t *data,size_t len,size_t *actual){
    @autoreleasepool{
        if(!data||!actual||!len||len>1024*1024)return NULL;
        id<MTLDevice> d=Device();id<MTLCommandQueue> q=Queue();if(!d||!q)return NULL;
        PGUpload *u=[PGUpload new];atomic_init(&u->status,0);u->queue=q;u->bytes=(len+3)&~(size_t)3;
        u->source=[d newBufferWithLength:u->bytes options:MTLResourceStorageModeShared];
        u->destination=[d newBufferWithLength:u->bytes options:MTLResourceStorageModePrivate];
        u->readback=[d newBufferWithLength:u->bytes options:MTLResourceStorageModeShared];
        if(!u->source||!u->destination||!u->readback)return NULL;
        NSUInteger allocated=u->source.allocatedSize+u->destination.allocatedSize+u->readback.allocatedSize;
        if(!allocated||allocated>4*1024*1024)return NULL;
        memset(u->source.contents,0,u->bytes);memcpy(u->source.contents,data,len);
        memset(u->readback.contents,0,u->bytes);*actual=allocated;
        return (__bridge_retained void *)u;
    }
}
void *platinum_game_texture_allocate(const uint8_t *data,size_t len,const PGMip *mips,size_t count,int srgb,size_t *actual){
    @autoreleasepool{
        if(!data||!mips||!actual||!len||len>1024*1024||!count||count>MaxMips)return NULL;
        NSUInteger bytes=0,expected=0;NSUInteger offsets[MaxMips],rows[MaxMips];
        for(NSUInteger i=0;i<count;i++){
            PGMip m=mips[i];
            if(!m.width||!m.height||m.width>16384||m.height>16384||
               m.width!=MAX(1u,mips[0].width>>i)||m.height!=MAX(1u,mips[0].height>>i)||
               m.row!=(size_t)m.width*4||m.bytes!=m.row*m.height||m.offset!=expected||
               expected>len||m.bytes>len-expected)return NULL;
            expected+=m.bytes;offsets[i]=bytes;rows[i]=(m.row+255)&~(size_t)255;
            if(rows[i]>MaxBatch/m.height||bytes>MaxBatch-rows[i]*m.height)return NULL;
            bytes+=rows[i]*m.height;
        }
        if(expected!=len||bytes>MaxBatch/2)return NULL;
        id<MTLDevice> dev=Device();id<MTLCommandQueue> q=Queue();if(!dev||!q)return NULL;
        PGUpload *u=[PGUpload new];atomic_init(&u->status,0);u->queue=q;u->bytes=bytes;u->levels=count;
        MTLTextureDescriptor *td=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:srgb?MTLPixelFormatRGBA8Unorm_sRGB:MTLPixelFormatRGBA8Unorm width:mips[0].width height:mips[0].height mipmapped:count>1];
        td.mipmapLevelCount=count;td.storageMode=MTLStorageModePrivate;td.usage=MTLTextureUsageShaderRead;
        u->texture=[dev newTextureWithDescriptor:td];
        u->source=[dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
        u->readback=[dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
        if(!u->texture||!u->source||!u->readback)return NULL;
        NSUInteger allocated=u->source.allocatedSize+u->readback.allocatedSize+u->texture.allocatedSize;
        if(!allocated||allocated>MaxBatch)return NULL;
        uint8_t *dst=u->source.contents;memset(dst,0,bytes);memset(u->readback.contents,0,bytes);
        for(NSUInteger i=0;i<count;i++){
            u->offsets[i]=offsets[i];u->rows[i]=rows[i];u->widths[i]=mips[i].width;u->heights[i]=mips[i].height;
            for(NSUInteger y=0;y<mips[i].height;y++)memcpy(dst+offsets[i]+y*rows[i],data+mips[i].offset+y*mips[i].row,mips[i].row);
        }
        *actual=allocated;return (__bridge_retained void *)u;
    }
}
int platinum_game_upload_start(void *handle){
    @autoreleasepool{
        PGUpload *u=(__bridge PGUpload *)handle;if(!u||atomic_load(&u->status)!=0)return 0;
        id<MTLCommandBuffer> cmd=[u->queue commandBuffer];if(!cmd)return 0;
        id<MTLBlitCommandEncoder> e=[cmd blitCommandEncoder];if(!e)return 0;
        if(u->destination){
            [e copyFromBuffer:u->source sourceOffset:0 toBuffer:u->destination destinationOffset:0 size:u->bytes];
            [e copyFromBuffer:u->destination sourceOffset:0 toBuffer:u->readback destinationOffset:0 size:u->bytes];
        }else{
            for(NSUInteger i=0;i<u->levels;i++){
                MTLSize sz=MTLSizeMake(u->widths[i],u->heights[i],1);MTLOrigin origin=MTLOriginMake(0,0,0);
                NSUInteger imageBytes=u->rows[i]*u->heights[i];
                [e copyFromBuffer:u->source sourceOffset:u->offsets[i] sourceBytesPerRow:u->rows[i] sourceBytesPerImage:imageBytes sourceSize:sz toTexture:u->texture destinationSlice:0 destinationLevel:i destinationOrigin:origin];
                [e copyFromTexture:u->texture sourceSlice:0 sourceLevel:i sourceOrigin:origin sourceSize:sz toBuffer:u->readback destinationOffset:u->offsets[i] destinationBytesPerRow:u->rows[i] destinationBytesPerImage:imageBytes];
            }
        }
        [e endEncoding];atomic_store(&u->status,1);
        [cmd addCompletedHandler:^(id<MTLCommandBuffer> done){
            BOOL ok=done.status==MTLCommandBufferStatusCompleted;
            if(ok){
                const uint8_t *a=u->source.contents,*b=u->readback.contents;
                if(u->destination)ok=memcmp(a,b,u->bytes)==0;
                else for(NSUInteger i=0;i<u->levels;i++)for(NSUInteger y=0;y<u->heights[i];y++)
                    if(memcmp(a+u->offsets[i]+y*u->rows[i],b+u->offsets[i]+y*u->rows[i],u->widths[i]*4))ok=NO;
            }
            u->source=nil;u->readback=nil;atomic_store_explicit(&u->status,ok?2:-1,memory_order_release);
        }];
        [cmd commit];return 1;
    }
}
int platinum_game_upload_status(void *handle){
    PGUpload *u=(__bridge PGUpload *)handle;return u?atomic_load_explicit(&u->status,memory_order_acquire):-1;
}
void platinum_game_upload_release(void *handle){
    @autoreleasepool{if(handle){PGUpload *u=(__bridge_transfer PGUpload *)handle;(void)u;}}
}
