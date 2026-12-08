//! Folded LAND paint interpretation, matching terrain.rs and terrain.wesl.
//! Not height blending, normal blending, anti-tiling, parallax, burn or shader parity.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct Paint {pub opacity:[f32;6],pub uv:[f32;2],pub tint:[f32;3],pub handedness:f32}
pub fn decode(count:u32,tile:f32,position:[f32;3],color:[f32;4],uv0:[f32;2],uv1:[f32;2],tangent_w:f32)->Option<Paint>{
    if count==0||count>6||!tile.is_finite()||tile<0.||tile==0.&&count>4||tangent_w==0.||
       !position.iter().chain(color.iter()).chain(uv0.iter()).chain(uv1.iter()).chain([&tangent_w]).all(|x|x.is_finite()){return None;}
    let mut opacity=[color[3],uv1[0],uv1[1],tangent_w.abs()-1.,if tile>0.{uv0[0]}else{0.},if tile>0.{uv0[1]}else{0.}];
    for (i,v) in opacity.iter_mut().enumerate(){
        if i>=count as usize{*v=0.;}else{*v=v.clamp(0.,1.);}
    }
    let uv=if tile>0.{[position[0]/tile,position[1]/tile]}else{uv0};
    if !uv.iter().all(|x|x.is_finite()){return None;}
    Some(Paint{opacity,uv,tint:[color[0],color[1],color[2]],handedness:tangent_w.signum()})
}
/// Ordered plain shares, computed AFTER interpolating opacities at a fragment.
/// Calling on vertices is diagnostic only; interpolation of shares is not equivalent.
pub fn ordered_shares(opacity:[f32;6])->Option<[f32;7]>{
    if !opacity.iter().all(|x|x.is_finite()){return None;}
    let mut out=[0.;7];let mut remaining=1.;
    for i in (0..6).rev(){let o=opacity[i].clamp(0.,1.);out[i+1]=o*remaining;remaining*=1.-o;}
    out[0]=remaining;Some(out)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn four_layer_uv_preserved(){
        let p=decode(4,0.,[64.,128.,0.],[0.8,0.7,0.6,0.25],[7.,8.],[0.5,0.75],-1.5).unwrap();
        assert_eq!(p.opacity,[0.25,0.5,0.75,0.5,0.,0.]);assert_eq!(p.uv,[7.,8.]);assert_eq!(p.handedness,-1.);assert_eq!(p.tint,[0.8,0.7,0.6]);
    }
    #[test]fn six_layers_restore_coordinates_and_order(){
        let p=decode(6,256.,[64.,128.,0.],[1.,1.,1.,0.25],[0.5,1.],[0.5,0.75],1.5).unwrap();
        assert_eq!(p.uv,[0.25,0.5]);assert_eq!(p.opacity,[0.25,0.5,0.75,0.5,0.5,1.]);
        assert_eq!(ordered_shares(p.opacity).unwrap(),[0.,0.,0.,0.,0.,0.,1.]);
        assert_eq!(ordered_shares([0.5,0.5,0.,0.,0.,0.]).unwrap(),[0.25,0.25,0.5,0.,0.,0.,0.]);
        assert!(decode(6,0.,[0.;3],[1.;4],[0.;2],[0.;2],1.).is_none());
        assert!(ordered_shares([f32::NAN;6]).is_none());
    }
}
