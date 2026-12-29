//! Pure stock touch geometry for compact/portrait viewports. No UIKit or ECS
//! dependencies, allocations, device model checks or per-frame layout mutation.
const PAD: f32 = 8.0;
const GAP: f32 = 8.0;
const ROW_GAP: f32 = 24.0;
const CAPTION_SPACE: f32 = 26.0;
pub(super) const STICK: usize = 25;
#[cfg(test)]
pub(super) const IDS: [usize; 15] = [0,1,2,3,4,6,7,8,18,19,20,21,22,23,24];

#[derive(Clone, Copy, Debug)]
pub(super) struct Deck {
    left: f32, top: f32, right: f32, bottom: f32, d: f32,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Spot { pub center: [f32; 2], pub diameter: f32 }

/// Original normalized Classic centers, after its existing stock spacing pass.
/// A moved placement is a user customization, not an adaptive stock slot.
pub(super) fn stock_center(id: usize) -> Option<[f32;2]> {
    Some(match id {
        0 => [0.961,0.220], 1 => [0.088,0.390], 2 => [0.961,0.390],
        3 => [0.805,0.897], 4 => [0.883,0.560], 6 => [0.961,0.560],
        7 => [0.088,0.560], 8 => [0.805,0.727],
        18 => [0.075,0.48], 19 => [0.910,0.812], 20 => [0.320,0.879],
        21 => [0.166,0.390], 22 => [0.088,0.220], 23 => [0.242,0.879],
        24 => [0.166,0.220], STICK => [0.133,0.838],
        _ => return None,
    })
}
pub(super) fn stock_mirror(id: usize, center: [f32;2]) -> Option<bool> {
    let [x,y]=stock_center(id)?;
    let close=|a:f32,b:f32|(a-b).abs()<0.0005;
    if close(center[0],x)&&close(center[1],y) { Some(false) }
    else if close(center[0],1.0-x)&&close(center[1],y) { Some(true) }
    else { None }
}

impl Deck {
    pub fn new(size: [f32;2], insets: [f32;4]) -> Option<Self> {
        let [w,h]=size;
        if !w.is_finite() || !h.is_finite() || w<=0.0 || h<=0.0 { return None; }
        if !insets.iter().all(|v| v.is_finite()) { return None; }
        let left=insets[0].clamp(0.0,w*0.45);
        let top=insets[1].clamp(0.0,h*0.45);
        let right=w-insets[2].clamp(0.0,w*0.45);
        let bottom=h-insets[3].clamp(0.0,h*0.45);
        let aw=right-left;
        let ah=bottom-top;
        // 6.84 control diameters + three gaps span both bottom groups.
        // 5.5 diameters + four row gaps, caption space and pads span the tallest column.
        // Prefer 44+ point targets; tiny split view may need smaller controls.
        let d=(aw.min(ah)*0.11).min(64.0)
            .min((aw-2.0*PAD-3.0*GAP)/6.9)
            .min((ah-2.0*PAD-4.0*ROW_GAP-CAPTION_SPACE)/5.5).floor();
        if d<20.0 { return None; }
        Some(Self{left,top,right,bottom,d})
    }
    pub fn spot(self,id:usize,mirror:bool)->Option<Spot> {
        let d=self.d;
        let r=d*0.5;
        let pitch=d+GAP;
        let row=d+ROW_GAP;
        let stick_d=d*1.8;
        let stick_hit=stick_d*0.65;
        let sx=self.left+PAD+stick_hit;
        let sy=self.bottom-PAD-CAPTION_SPACE-stick_hit;
        let left=self.left+PAD+r;
        let third=sy-stick_hit-ROW_GAP-r;
        let grab=sx+stick_hit+GAP+r;
        let right=self.right-PAD-r;
        let ads_r=d*0.75;
        let ax=self.right-PAD-ads_r;
        let ay=self.bottom-PAD-CAPTION_SPACE-ads_r;
        let reload=ax-ads_r-GAP-r;
        let sneak=ay-ads_r-ROW_GAP-r;
        let aim=sneak-row;
        let (mut x,y,diameter)=match id {
            22 => (left,third-2.0*row,d), 24 => (left+pitch,third-2.0*row,d),
            1 => (left,third-row,d), 21 => (left+pitch,third-row,d),
            7 => (left,third,d), 18 => (left+pitch,third,d),
            STICK => (sx,sy,stick_d), 23 => (grab,sy,d), 20 => (grab+pitch,sy,d),
            0 => (right,aim-2.0*row,d), 2 => (right,aim-row,d),
            6 => (right,aim,d), 4 => (right-pitch,aim,d),
            8 => (reload,sneak,d), 3 => (reload,ay,d), 19 => (ax,ay,d*1.5),
            _ => return None,
        };
        if mirror { x=self.left+self.right-x; }
        Some(Spot{center:[x,y],diameter})
    }
    #[cfg(test)]
    pub fn edges(self)->[f32;4] { [self.left,self.top,self.right,self.bottom] }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folded_unfolded_landscape_portrait_and_mirrored_have_no_contact_overlap() {
        for size in [[678.,466.],[890.,626.],[466.,678.],[626.,890.],[320.,450.],[500.,360.],[852.,393.],[740.,350.]] {
            for safe in [[0.;4],[24.,12.,30.,20.],[0.,40.,0.,34.]] {
                let deck=Deck::new(size,safe).expect("usable scene");
                for mirror in [false,true] {
                    let ids=IDS.into_iter().chain([STICK]).collect::<Vec<_>>();
                    for (i,id) in ids.iter().copied().enumerate() {
                        let a=deck.spot(id,mirror).unwrap();
                        let ra=a.diameter*if id==STICK {0.65}else{0.5};
                        let [l,t,r,b]=deck.edges();
                        assert!(a.center[0]-ra>=l+PAD-0.01 && a.center[0]+ra<=r-PAD+0.01);
                        assert!(a.center[1]-ra>=t+PAD-0.01 && a.center[1]+ra<=b-PAD+0.01);
                        for other in ids[i+1..].iter().copied() {
                            let q=deck.spot(other,mirror).unwrap();
                            let rb=q.diameter*if other==STICK {0.65}else{0.5};
                            let dx=(a.center[0]-q.center[0]).abs();
                            let dy=(a.center[1]-q.center[1]).abs();
                            assert!(dx+0.01>=ra+rb+GAP || dy+0.01>=ra+rb+GAP,
                                "size={size:?} safe={safe:?} controls={id}/{other} dx={dx} dy={dy}");
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn wide_duo_scenes_adapt_and_custom_placements_stay_unchanged() {
        // Device gating is in Config, not the viewport geometry. Wide Duo split
        // scenes still need the adaptive deck; normal iPhones never call it.
        assert!(Deck::new([852.,393.],[0.;4]).is_some());
        assert_eq!(stock_mirror(22,[0.088,0.220]),Some(false));
        assert_eq!(stock_mirror(22,[0.912,0.220]),Some(true));
        assert_eq!(stock_mirror(22,[0.3,0.4]),None);
    }
}
