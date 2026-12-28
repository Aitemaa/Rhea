//! Line icons drawn on a 24-unit grid.

use std::f32::consts::{FRAC_PI_2, PI};

use rhea_core::Color;

use crate::draw::{Canvas, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Help,
    Replay,
    Speaker,
    SpeakerOff,
    Mic,
    MicOff,
    Folder,
    Copy,
    Check,
    Pencil,
    Trash,
    ChevronDown,
    Play,
    Close,
}

const STROKE: f32 = 1.75;

impl Canvas<'_> {
    pub fn icon(&mut self, icon: Icon, x: f32, y: f32, size: f32, color: Color) {
        let u = size / 24.0;
        let width = STROKE * u;
        let p = |px: f32, py: f32| (x + px * u, y + py * u);
        let mut lines: Vec<Vec<(f32, f32)>> = Vec::new();
        match icon {
            Icon::Help => {
                self.stroke_circle(x + 12.0 * u, y + 12.0 * u, 9.0 * u, width, color);
                let (cx, cy) = p(12.0, 9.8);
                self.stroke_arc(cx, cy, 2.8 * u, -PI * 0.95, FRAC_PI_2 * 0.75, width, color);
                lines.push(vec![p(13.1, 12.3), p(12.0, 13.4), p(12.0, 14.2)]);
                self.fill_circle(x + 12.0 * u, y + 17.2 * u, 1.05 * u, color);
            }
            Icon::Replay => {
                let (cx, cy) = p(12.0, 12.0);
                self.stroke_arc(cx, cy, 8.0 * u, -PI * 0.9, PI * 0.95, width, color);
                lines.push(vec![p(4.0, 4.8), p(4.0, 9.8), p(9.0, 9.8)]);
            }
            Icon::Speaker | Icon::SpeakerOff => {
                lines.push(vec![
                    p(4.0, 9.5),
                    p(4.0, 14.5),
                    p(7.5, 14.5),
                    p(12.0, 19.0),
                    p(12.0, 5.0),
                    p(7.5, 9.5),
                    p(4.0, 9.5),
                ]);
                if icon == Icon::Speaker {
                    let (cx, cy) = p(13.0, 12.0);
                    self.stroke_arc(cx, cy, 3.9 * u, -0.9, 0.9, width, color);
                    self.stroke_arc(cx, cy, 7.4 * u, -0.85, 0.85, width, color);
                } else {
                    lines.push(vec![p(16.0, 9.5), p(21.0, 14.5)]);
                    lines.push(vec![p(21.0, 9.5), p(16.0, 14.5)]);
                }
            }
            Icon::Mic | Icon::MicOff => {
                let (bx, by) = p(9.0, 3.0);
                let body = Rect::new(
                    bx - width * 0.5,
                    by - width * 0.5,
                    6.0 * u + width,
                    11.0 * u + width,
                );
                self.stroke_round_rect(body, body.w * 0.5, width, color);
                let (cx, cy) = p(12.0, 11.5);
                self.stroke_arc(cx, cy, 6.5 * u, 0.0, PI, width, color);
                lines.push(vec![p(12.0, 18.0), p(12.0, 21.0)]);
                if icon == Icon::MicOff {
                    lines.push(vec![p(4.0, 3.5), p(20.0, 20.5)]);
                }
            }
            Icon::Folder => lines.push(vec![
                p(3.5, 18.0),
                p(3.5, 6.0),
                p(9.5, 6.0),
                p(11.5, 8.5),
                p(20.5, 8.5),
                p(20.5, 18.0),
                p(3.5, 18.0),
            ]),
            Icon::Copy => {
                let (fx, fy) = p(8.5, 8.5);
                self.stroke_round_rect(
                    Rect::new(fx, fy, 11.5 * u, 11.5 * u),
                    2.2 * u,
                    width,
                    color,
                );
                lines.push(vec![
                    p(5.5, 15.5),
                    p(4.5, 14.5),
                    p(4.5, 5.5),
                    p(5.5, 4.5),
                    p(14.5, 4.5),
                    p(15.5, 5.5),
                ]);
            }
            Icon::Check => lines.push(vec![p(5.0, 12.5), p(10.0, 17.5), p(19.5, 7.0)]),
            Icon::Pencil => lines.push(vec![
                p(4.5, 19.5),
                p(5.5, 15.5),
                p(16.0, 5.0),
                p(19.0, 8.0),
                p(8.5, 18.5),
                p(4.5, 19.5),
            ]),
            Icon::Trash => {
                lines.push(vec![p(4.5, 7.0), p(19.5, 7.0)]);
                lines.push(vec![p(9.5, 7.0), p(9.5, 4.5), p(14.5, 4.5), p(14.5, 7.0)]);
                lines.push(vec![p(6.5, 7.0), p(7.5, 19.5), p(16.5, 19.5), p(17.5, 7.0)]);
            }
            Icon::ChevronDown => lines.push(vec![p(8.0, 10.0), p(12.0, 14.0), p(16.0, 10.0)]),
            Icon::Play => {
                self.fill_triangle(p(8.0, 5.5), p(8.0, 18.5), p(18.5, 12.0), color);
            }
            Icon::Close => {
                lines.push(vec![p(6.5, 6.5), p(17.5, 17.5)]);
                lines.push(vec![p(17.5, 6.5), p(6.5, 17.5)]);
            }
        }
        for line in lines {
            self.stroke_polyline(&line, width, color);
        }
    }
}
