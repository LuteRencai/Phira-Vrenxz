use super::{StaticTween, TweenFunction, TweenId, Tweenable, Vector};
use std::sync::Arc;

#[derive(Clone)]
pub struct Keyframe<T> {
    pub time: f64,
    pub value: T,
    pub tween: Arc<dyn TweenFunction>,
}

impl<T> Keyframe<T> {
    pub fn new(time: f64, value: T, tween: TweenId) -> Self {
        Self {
            time,
            value,
            tween: StaticTween::get_rc(tween),
        }
    }
}

#[derive(Clone)]

pub struct Anim<T: Tweenable> {
    pub time: f64,
    pub keyframes: Box<[Keyframe<T>]>,
    pub cursor: usize,

    pub next: Option<Box<Anim<T>>>,
}

impl<T: Tweenable> Default for Anim<T> {
    fn default() -> Self {
        Self {
            time: 0.0,
            keyframes: [].into(),
            cursor: 0,
            next: None,
        }
    }
}

impl<T: Tweenable> Anim<T> {
    pub fn new(keyframes: Vec<Keyframe<T>>) -> Self {
        assert!(!keyframes.is_empty());

        Self {
            keyframes: keyframes.into_boxed_slice(),
            time: 0.0,
            cursor: 0,
            next: None,
        }
    }

    pub fn fixed(value: T) -> Self {
        Self {
            keyframes: Box::new([Keyframe::new(0.0, value, 0)]),
            time: 0.0,
            cursor: 0,
            next: None,
        }
    }

    pub fn is_default(&self) -> bool {
        self.keyframes.is_empty() && self.next.is_none()
    }

    pub fn chain(elements: Vec<Anim<T>>) -> Self {
        if elements.is_empty() {
            return Self::default();
        }
        let mut elements: Vec<_> = elements.into_iter().map(Box::new).collect();
        elements.last_mut().unwrap().next = None;
        while elements.len() > 1 {
            let last = elements.pop().unwrap();
            elements.last_mut().unwrap().next = Some(last);
        }
        *elements.into_iter().next().unwrap()
    }

    pub fn dead(&self) -> bool {
        self.cursor + 1 >= self.keyframes.len()
    }

    pub fn set_time(&mut self, time: f64) {
        if self.keyframes.is_empty() || time == self.time {
            self.time = time;
            return;
        }
        while let Some(kf) = self.keyframes.get(self.cursor + 1) {
            if kf.time > time {
                break;
            }
            self.cursor += 1;
        }
        while self.cursor != 0 && self.keyframes[self.cursor].time > time {
            self.cursor -= 1;
        }
        self.time = time;
        if let Some(next) = &mut self.next {
            next.set_time(time);
        }
    }

    fn now_opt_inner(&self) -> Option<T> {
        if self.keyframes.is_empty() {
            return None;
        }
        Some(if self.cursor == self.keyframes.len() - 1 {
            self.keyframes[self.cursor].value.clone()
        } else {
            let kf1 = &self.keyframes[self.cursor];
            let kf2 = &self.keyframes[self.cursor + 1];
            let dt = kf2.time - kf1.time;
            if !(dt > 0.0) {
                // 两个关键帧时间相同（RPE 里 startTime == endTime 的事件会展开成这样一对），
                // 或者关键帧不是严格递增。这里不能做除法：0/0 会得到 NaN，NaN 一路传到
                // alpha 上会让判定线和它的 Note 整帧消失（表现为“判定线有时不显示”）。
                // 时间相同意味着瞬时跳变，直接取后一帧的值。
                return Some(kf2.value.clone());
            }
            // 时间回退（重开、暂停恢复、跳转）时 t 会变成负数并向外插值，
            // 同样可能把 alpha 拉成负值，这里一律钳在 [0, 1]。
            let t = ((self.time - kf1.time) / dt).clamp(0.0, 1.0);
            T::tween(&kf1.value, &kf2.value, kf1.tween.y(t as f32))
        })
    }

    pub fn now_opt(&self) -> Option<T> {
        self.now_opt_inner().map(|now| {
            // 后继链为空（RPE 多层事件里某一层没有任何事件）时 now_opt 会返回 None，
            // 以前直接 unwrap 会 panic（called Option::unwrap() on a None value）。
            if let Some(next) = &self.next {
                if let Some(next_now) = next.now_opt() {
                    T::add(&now, &next_now)
                } else {
                    now
                }
            } else {
                now
            }
        })
    }

    pub fn map_value(&mut self, mut f: impl FnMut(T) -> T) {
        self.keyframes.iter_mut().for_each(|it| it.value = f(it.value.clone()));
        if let Some(next) = &mut self.next {
            next.map_value(f);
        }
    }
}

impl<T: Tweenable + Default> Anim<T> {
    pub fn now(&self) -> T {
        self.now_opt().unwrap_or_default()
    }
}

pub type AnimFloat = Anim<f32>;
#[derive(Default)]
pub struct AnimVector(pub AnimFloat, pub AnimFloat);

impl AnimVector {
    pub fn fixed(v: Vector) -> Self {
        Self(AnimFloat::fixed(v.x), AnimFloat::fixed(v.y))
    }

    pub fn set_time(&mut self, time: f64) {
        self.0.set_time(time);
        self.1.set_time(time);
    }

    pub fn now(&self) -> Vector {
        Vector::new(self.0.now(), self.1.now())
    }

    pub fn now_with_def(&self, x: f32, y: f32) -> Vector {
        Vector::new(self.0.now_opt().unwrap_or(x), self.1.now_opt().unwrap_or(y))
    }
}
