// Ordered same-owner cascade/PCF comparison. No scene output or depth export.
struct Cascade { clip:mat4x4<f32>, params:vec4<f32> }
struct Case { position:vec4<f32>, normal:vec4<f32>, expected:vec4<f32>, a:vec4<f32>, b:vec4<f32> }
struct Packet { direction_bias:vec4<f32>, params:vec4<f32>, cascades:array<Cascade,4>, cases:array<Case,8> }
@group(0) @binding(0) var shadow:texture_depth_2d_array;
@group(0) @binding(1) var<storage,read_write> result:array<u32,2>;
@group(0) @binding(2) var<storage,read> packet:Packet;
@group(0) @binding(3) var comparison:sampler_comparison;
fn project(c:Cascade,p:vec3<f32>,n:vec3<f32>)->vec4<f32>{
    let q=c.clip*vec4<f32>(p+n*(packet.direction_bias.w*c.params.x)+packet.direction_bias.xyz*packet.params.x,1.0);
    if q.w<=0.0{return vec4<f32>(0.0);}
    let ndc=q.xyz/q.w;
    if any(abs(ndc.xy)>vec2<f32>(1.0))||ndc.z<0.0||ndc.z>1.0{return vec4<f32>(0.0);}
    return vec4<f32>(ndc.xy*vec2<f32>(0.5,-0.5)+vec2<f32>(0.5),ndc.z,1.0);
}
fn tap(p:vec2<i32>,layer:i32,ref_depth:f32,size:vec2<i32>)->f32{
    let depth=textureLoad(shadow,clamp(p,vec2<i32>(0),size-vec2<i32>(1)),layer,0);
    return select(0.0,1.0,ref_depth>=depth);
}
fn pcf(q:vec4<f32>,layer:i32)->vec2<f32>{
    if q.w==0.0{return vec2<f32>(1.0);}
    let size=vec2<i32>(textureDimensions(shadow,0));
    let p=q.xy*vec2<f32>(size)-vec2<f32>(0.5);
    let base=vec2<i32>(floor(p));let f=fract(p);
    let a=mix(tap(base,layer,q.z,size),tap(base+vec2<i32>(1,0),layer,q.z,size),f.x);
    let b=mix(tap(base+vec2<i32>(0,1),layer,q.z,size),tap(base+vec2<i32>(1,1),layer,q.z,size),f.x);
    return vec2<f32>(textureSampleCompareLevel(shadow,comparison,q.xy,layer,q.z),mix(a,b,f.y));
}
@compute @workgroup_size(1)
fn verify(){
    var valid=true;
    let count=u32(packet.params.z);let cases=u32(packet.params.w);
    if count==0u||count>4u||cases==0u||cases>8u{result[0]=0u;result[1]=0u;return;}
    for(var j=0u;j<cases;j++){
        let x=packet.cases[j];var index=0u;
        for(;index<count;index++){if x.position.w<packet.cascades[index].params.y{break;}}
        if index>=count||index!=u32(x.expected.x){valid=false;continue;}
        let c=packet.cascades[index];let a=project(c,x.position.xyz,x.normal.xyz);
        let layer=i32(c.params.z);
        if layer<0||u32(layer)>=textureNumLayers(shadow){valid=false;continue;}
        if any(abs(a-x.a)>vec4<f32>(0.002)){valid=false;}
        var values=pcf(a,layer);
        var blend=0.0;let near=(1.0-packet.params.y)*c.params.y;
        if index+1u<count&&packet.params.y>0.0&&x.position.w>=near{
            blend=clamp((x.position.w-near)/(c.params.y-near),0.0,1.0);
            let n=packet.cascades[index+1u];let b=project(n,x.position.xyz,x.normal.xyz);
            let next_layer=i32(n.params.z);
            if next_layer<0||u32(next_layer)>=textureNumLayers(shadow){valid=false;continue;}
            if any(abs(b-x.b)>vec4<f32>(0.002)){valid=false;}
            let other=pcf(b,next_layer);
            if !(abs(other.x-other.y)<=0.025){valid=false;}
            values=mix(values,other,blend);
        }
        if !(abs(blend-x.expected.y)<=0.002)||!(abs(values.x-values.y)<=0.025)||!(all(values>=vec2<f32>(0.0))&&all(values<=vec2<f32>(1.0))){valid=false;}
    }
    result[0]=select(0u,0x504c4154u,valid);result[1]=select(0u,0x53484457u,valid);
}
