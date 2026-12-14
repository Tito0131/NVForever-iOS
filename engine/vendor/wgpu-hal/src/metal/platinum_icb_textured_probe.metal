// Textured inherited-pipeline ICB proof. Not a production material shader.
#include <metal_stdlib>
#include <metal_command_buffer>
using namespace metal;
struct PGTIOut { float4 position [[position]]; };
struct PGTIMaterial {
    texture2d<float> image [[id(0)]];
    sampler sample_state [[id(1)]];
};
vertex PGTIOut pgti_vertex(uint id [[vertex_id]]) {
    const float2 p[3]={float2(-1,-1),float2(3,-1),float2(-1,3)};
    return {float4(p[id],0.5,1.0)};
}
fragment float4 pgti_direct(PGTIOut in [[stage_in]],
    texture2d<float> image [[texture(0)]], sampler sample_state [[sampler(0)]]) {
    return image.sample(sample_state,in.position.xy/32.0);
}
fragment float4 pgti_direct_mask(PGTIOut in [[stage_in]],
    texture2d<float> image [[texture(0)]], sampler sample_state [[sampler(0)]]) {
    float4 c=image.sample(sample_state,in.position.xy/32.0);
    if(c.a<0.5) discard_fragment();
    return c;
}
fragment float4 pgti_argument(PGTIOut in [[stage_in]],
    constant PGTIMaterial& material [[buffer(0)]]) {
    return material.image.sample(material.sample_state,in.position.xy/32.0);
}
fragment float4 pgti_argument_mask(PGTIOut in [[stage_in]],
    constant PGTIMaterial& material [[buffer(0)]]) {
    float4 c=material.image.sample(material.sample_state,in.position.xy/32.0);
    if(c.a<0.5) discard_fragment();
    return c;
}
struct PGTICommands { command_buffer commands [[id(0)]]; };
struct PGTIIndexedArgs { uint index_count; uint instance_count; uint first_index; int base_vertex; uint first_instance; };
kernel void pgti_translate(device const PGTICommands* container [[buffer(0)]],
    device const PGTIIndexedArgs* args [[buffer(1)]],
    device ushort* indices [[buffer(2)]], uint tid [[thread_position_in_grid]]) {
    if(tid>=2) return;
    render_command cmd(container->commands,tid);
    cmd.reset();
    PGTIIndexedArgs a=args[tid];
    if(a.index_count==0||a.instance_count==0||a.first_index>3||a.index_count>3-a.first_index) return;
    cmd.draw_indexed_primitives(primitive_type::triangle,a.index_count,
        indices+a.first_index,a.instance_count,a.base_vertex,a.first_instance);
}
