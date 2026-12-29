// SPDX-License-Identifier: MIT
//! Floats and what goes around them, with the numbers that Chromium gives.
use super::pages::check;

#[test]
fn floats_go_to_a_side_and_below_when_there_is_no_room() {
    check(&[
        (
            r#"<div style="width: 100px"><i style="float: left; width: 40px; height: 10px"></i><i style="float: left; width: 40px; height: 20px"></i><i style="float: left; width: 40px; height: 5px"></i><i style="float: right; width: 30px; height: 30px"></i><i style="float: right; width: 40px; height: 5px"></i></div>"#,
            &[
                ([0.0, 0.0, 100.0, 0.0], [100, 0, 100, 50]),
                ([0.0, 0.0, 40.0, 10.0], [40, 10, 40, 10]),
                ([40.0, 0.0, 40.0, 20.0], [40, 20, 40, 20]),
                ([0.0, 20.0, 40.0, 5.0], [40, 5, 40, 5]),
                ([70.0, 20.0, 30.0, 30.0], [30, 30, 30, 30]),
                ([30.0, 25.0, 40.0, 5.0], [40, 5, 40, 5]),
            ],
        ),
        (
            r#"<div style="width: 100px"><i style="float: left; width: 150px; height: 10px"></i><i style="float: left; width: 10px; height: 10px"></i></div>"#,
            &[
                ([0.0, 0.0, 100.0, 0.0], [100, 0, 150, 20]),
                ([0.0, 0.0, 150.0, 10.0], [150, 10, 150, 10]),
                ([0.0, 10.0, 10.0, 10.0], [10, 10, 10, 10]),
            ],
        ),
        (
            r#"<div style="width: 100px"><i style="float: left; width: 40px; height: 10px; margin: 5px 10px"></i><i style="float: right; width: 30px; height: 10px; margin-left: -10px"></i><i style="float: left; width: 60px; height: 10px; margin-right: -40px"></i></div>"#,
            &[
                ([0.0, 0.0, 100.0, 0.0], [100, 0, 120, 15]),
                ([10.0, 5.0, 40.0, 10.0], [40, 10, 40, 10]),
                ([70.0, 0.0, 30.0, 10.0], [30, 10, 30, 10]),
                ([60.0, 0.0, 60.0, 10.0], [60, 10, 60, 10]),
            ],
        ),
        (
            r#"<div style="width: 90px"><i style="float: left; width: 0px; height: 10px"></i><i style="float: left; width: 33.3333%; height: 5px"></i><i style="float: left; width: 33.3333%; height: 5px"></i><i style="float: left; width: 33.3333%; height: 5px"></i></div>"#,
            &[
                ([0.0, 0.0, 90.0, 0.0], [90, 0, 90, 5]),
                ([0.0, 0.0, 0.0, 10.0], [0, 10, 0, 10]),
                ([0.0, 0.0, 29.98, 5.0], [30, 5, 30, 5]),
                ([29.98, 0.0, 29.98, 5.0], [30, 5, 30, 5]),
                ([59.97, 0.0, 29.98, 5.0], [30, 5, 30, 5]),
            ],
        ),
        (
            r#"<div style="width: 100px; direction: rtl"><i style="float: inline-start; width: 10px; height: 10px"></i><i style="float: inline-end; width: 20px; height: 10px"></i></div>"#,
            &[
                ([0.0, 0.0, 100.0, 0.0], [100, 0, 100, 10]),
                ([90.0, 0.0, 10.0, 10.0], [10, 10, 10, 10]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
            ],
        ),
        (
            r#"<div style="width: 50px"><i style="float: left; width: 20px; height: 20px"></i></div><div style="width: 30px; margin-left: 60px"><i style="float: left; width: 40px; height: 10px"></i></div>"#,
            &[
                ([0.0, 0.0, 50.0, 0.0], [50, 0, 50, 20]),
                ([0.0, 0.0, 20.0, 20.0], [20, 20, 20, 20]),
                ([60.0, 0.0, 30.0, 0.0], [30, 0, 40, 10]),
                ([60.0, 0.0, 40.0, 10.0], [40, 10, 40, 10]),
            ],
        ),
    ]);
}

#[test]
fn lines_are_shorter_beside_floats() {
    check(&[
        (
            r#"<div style="width: 120px"><i style="float: left; width: 40px; height: 30px"></i><span>every block of the note keeps typing in order</span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 80.0], [120, 80, 120, 80]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 1.0, 115.88, 77.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px"><i style="float: right; width: 40px; height: 30px"></i><span>every</span> block of the <span>note</span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 40.0], [120, 40, 120, 40]),
                ([80.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 1.0, 36.69, 17.0], [0, 0, 0, 0]),
                ([41.7, 21.0, 29.2, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px; text-align: center"><i style="float: left; width: 40px; height: 30px"></i><span>every</span> block <span>of</span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 40.0], [120, 40, 120, 40]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([42.06, 1.0, 36.69, 17.0], [0, 0, 0, 0]),
                ([73.73, 21.0, 12.52, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px; text-align: right"><i style="float: right; width: 40px; height: 30px"></i><span>every</span> block <span>of</span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 40.0], [120, 40, 120, 40]),
                ([80.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([4.13, 1.0, 36.69, 17.0], [0, 0, 0, 0]),
                ([67.48, 21.0, 12.52, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px; direction: rtl"><i style="float: left; width: 40px; height: 30px"></i><span>every</span> block</div>"#,
            &[
                ([0.0, 0.0, 120.0, 20.0], [120, 20, 120, 30]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([44.13, 1.0, 36.69, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px; text-indent: 30px"><i style="float: left; width: 40px; height: 30px"></i><span>every</span> block <span>of</span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 40.0], [120, 40, 120, 40]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([70.0, 1.0, 36.69, 17.0], [0, 0, 0, 0]),
                ([79.19, 21.0, 12.52, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 60px"><i style="float: left; width: 40px; height: 30px"></i><span>continues</span></div>"#,
            &[
                ([0.0, 0.0, 60.0, 50.0], [60, 50, 64, 50]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 31.0, 64.22, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 60px"><i style="float: left; width: 40px; height: 10px"></i><i style="float: left; width: 30px; height: 10px"></i><span>note</span></div>"#,
            &[
                ([0.0, 0.0, 60.0, 30.0], [60, 30, 60, 30]),
                ([0.0, 0.0, 40.0, 10.0], [40, 10, 40, 10]),
                ([0.0, 10.0, 30.0, 10.0], [30, 10, 30, 10]),
                ([30.0, 11.0, 29.2, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 0"><i style="float: left; width: 20px; height: 30px"></i><span>a</span></div>"#,
            &[
                ([0.0, 0.0, 0.0, 20.0], [0, 20, 28, 30]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([20.0, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn floats_inside_a_line_are_beside_it_if_they_fit() {
    check(&[
        (
            r#"<div style="width: 120px">every <i style="float: left; width: 40px; height: 30px"></i><span>block</span> of</div>"#,
            &[
                ([0.0, 0.0, 120.0, 40.0], [120, 40, 120, 40]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([80.86, 1.0, 35.03, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px">every <i style="float: left; width: 90px; height: 30px"></i><span>block</span> of</div>"#,
            &[
                ([0.0, 0.0, 120.0, 20.0], [120, 20, 120, 50]),
                ([0.0, 20.0, 90.0, 30.0], [90, 30, 90, 30]),
                ([40.86, 1.0, 35.03, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px">every <i style="float: left; width: 90px; height: 30px"></i><i style="float: left; width: 5px; height: 5px"></i><span>block</span> of</div>"#,
            &[
                ([0.0, 0.0, 120.0, 20.0], [120, 20, 120, 50]),
                ([0.0, 20.0, 90.0, 30.0], [90, 30, 90, 30]),
                ([90.0, 20.0, 5.0, 5.0], [5, 5, 5, 5]),
                ([40.86, 1.0, 35.03, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 90px">contin <span>in<i style="float: left; width: 5px; height: 5px"></i>block</span> and</div>"#,
            &[
                ([0.0, 0.0, 90.0, 40.0], [90, 40, 90, 40]),
                ([5.0, 21.0, 46.72, 17.0], [0, 0, 0, 0]),
                ([0.0, 20.0, 5.0, 5.0], [5, 5, 5, 5]),
            ],
        ),
        (
            r#"<div style="width: 120px">a <span style="position: relative; left: 5px; top: 3px">b <i style="float: right; width: 20px; height: 10px"></i><span>c</span></span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 20.0], [120, 20, 125, 21]),
                ([17.52, 4.0, 20.02, 17.0], [0, 0, 0, 0]),
                ([105.0, 3.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([30.03, 4.0, 7.5, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px; white-space: pre-line">a
<i style="float: left; width: 20px; height: 10px"></i><span>c</span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 40.0], [120, 40, 120, 40]),
                ([0.0, 20.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([20.0, 21.0, 7.5, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 120px; white-space: pre">a
<i style="float: left; width: 20px; height: 10px"></i></div>"#,
            &[
                ([0.0, 0.0, 120.0, 20.0], [120, 20, 120, 30]),
                ([0.0, 20.0, 20.0, 10.0], [20, 10, 20, 10]),
            ],
        ),
        (
            r#"<div style="width: 120px"><span>every block of the note keeps typing in order</span><i style="float: right; width: 30px; height: 30px"></i></div><div><span>after</span></div>"#,
            &[
                ([0.0, 0.0, 120.0, 60.0], [120, 60, 120, 70]),
                ([0.0, 1.0, 117.59, 57.0], [0, 0, 0, 0]),
                ([90.0, 40.0, 30.0, 30.0], [30, 30, 30, 30]),
                ([0.0, 60.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 61.0, 30.02, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn clear_moves_boxes_below_floats() {
    check(&[
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i><i style="float: right; width: 20px; height: 50px"></i><p style="clear: left; margin: 0">a</p></div>"#,
            &[
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([620.0, 0.0, 20.0, 50.0], [20, 50, 20, 50]),
                ([0.0, 30.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i><i style="float: right; width: 20px; height: 50px"></i><p style="clear: right; margin: 0">a</p></div>"#,
            &[
                ([0.0, 0.0, 640.0, 70.0], [640, 70, 640, 70]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([620.0, 0.0, 20.0, 50.0], [20, 50, 20, 50]),
                ([0.0, 50.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i><i style="float: right; width: 20px; height: 50px"></i><p style="clear: both; margin: 0">a</p></div>"#,
            &[
                ([0.0, 0.0, 640.0, 70.0], [640, 70, 640, 70]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([620.0, 0.0, 20.0, 50.0], [20, 50, 20, 50]),
                ([0.0, 50.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="direction: rtl"><i style="float: left; width: 20px; height: 30px"></i><i style="float: right; width: 20px; height: 50px"></i><p style="clear: inline-start; margin: 0">a</p></div>"#,
            &[
                ([0.0, 0.0, 640.0, 70.0], [640, 70, 640, 70]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([620.0, 0.0, 20.0, 50.0], [20, 50, 20, 50]),
                ([0.0, 50.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i><i style="float: left; clear: left; width: 10px; height: 10px"></i><i style="float: right; width: 20px; height: 50px"></i></div>"#,
            &[
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 80]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 30.0, 10.0, 10.0], [10, 10, 10, 10]),
                ([620.0, 30.0, 20.0, 50.0], [20, 50, 20, 50]),
            ],
        ),
        (
            r#"<div style="overflow: hidden"><i style="float: left; width: 20px; height: 30px"></i><div style="clear: both"></div></div><span>a</span>"#,
            &[
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 30]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 30.0, 640.0, 0.0], [640, 0, 640, 0]),
                ([0.0, 31.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i><table style="clear: left"><tbody><tr><td>a</td></tr></tbody></table></div>"#,
            &[
                ([0.0, 0.0, 640.0, 56.0], [640, 56, 640, 56]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 30.0, 14.34, 26.0], [14, 26, 14, 26]),
                ([2.0, 32.0, 10.34, 22.0], [10, 22, 10, 22]),
                ([2.0, 32.0, 10.34, 22.0], [10, 22, 10, 22]),
                ([2.0, 32.0, 10.34, 22.0], [10, 22, 10, 22]),
            ],
        ),
    ]);
}

#[test]
fn clearance_keeps_margins_apart() {
    check(&[
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i><p style="clear: left">a</p></div>"#,
            &[
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 30.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="padding: 1px"><i style="float: left; width: 20px; height: 30px"></i><p style="clear: left; margin-top: 50px">a</p></div>"#,
            &[
                ([0.0, 0.0, 640.0, 87.0], [640, 87, 640, 87]),
                ([1.0, 1.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([1.0, 51.0, 638.0, 20.0], [638, 20, 638, 20]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i><p>x</p><p style="clear: left; margin-top: 50px">a</p></div>"#,
            &[
                ([0.0, 15.0, 640.0, 90.0], [640, 90, 640, 90]),
                ([0.0, 15.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 15.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 85.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div style="height: 10px"></div><div><i style="float: left; width: 20px; height: 30px"></i><div><p style="clear: left">a</p></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 10.0], [640, 10, 640, 10]),
                ([0.0, 10.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([0.0, 10.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 10.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([0.0, 40.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 20px; height: 10px"></i><div style="height: 20px; margin-bottom: 9px"></div><p style="clear: both; margin: 0"></p></div><span>a</span>"#,
            &[
                ([0.0, 0.0, 640.0, 29.0], [640, 29, 640, 29]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 29.0, 640.0, 0.0], [640, 0, 640, 0]),
                ([0.0, 30.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="height: 5px; margin-bottom: 10px"><i style="float: left; width: 20px; height: 40px"></i></div><div style="clear: left; margin-top: -20px">a</div>"#,
            &[
                ([0.0, 0.0, 640.0, 5.0], [640, 5, 640, 40]),
                ([0.0, 0.0, 20.0, 40.0], [20, 40, 20, 40]),
                ([0.0, 40.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
    ]);
}

#[test]
fn boxes_with_a_context_of_their_own_go_beside_floats() {
    check(&[
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><i style="float: right; width: 30px; height: 20px"></i><div style="overflow: hidden"><span>every block of the note keeps typing in order</span></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 60.0], [200, 60, 200, 60]),
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([170.0, 0.0, 30.0, 20.0], [30, 20, 30, 20]),
                ([50.0, 0.0, 120.0, 60.0], [120, 60, 120, 60]),
                ([50.0, 1.0, 117.59, 57.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><i style="float: right; width: 30px; height: 20px"></i><div style="display: flow-root"><span>every block of the note keeps typing in order</span></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 60.0], [200, 60, 200, 60]),
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([170.0, 0.0, 30.0, 20.0], [30, 20, 30, 20]),
                ([50.0, 0.0, 120.0, 60.0], [120, 60, 120, 60]),
                ([50.0, 1.0, 117.59, 57.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><i style="float: right; width: 30px; height: 20px"></i><div style="display: flex"><span>every block of the note keeps typing in order</span></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 60.0], [200, 60, 200, 60]),
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([170.0, 0.0, 30.0, 20.0], [30, 20, 30, 20]),
                ([50.0, 0.0, 120.0, 60.0], [120, 60, 120, 60]),
                ([50.0, 0.0, 120.0, 60.0], [120, 60, 120, 60]),
            ],
        ),
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><i style="float: right; width: 30px; height: 20px"></i><div style="display: grid"><span>every block of the note keeps typing in order</span></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 60.0], [200, 60, 200, 60]),
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([170.0, 0.0, 30.0, 20.0], [30, 20, 30, 20]),
                ([50.0, 0.0, 120.0, 60.0], [120, 60, 120, 60]),
                ([50.0, 0.0, 120.0, 60.0], [120, 60, 120, 60]),
            ],
        ),
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><table style="border-spacing: 0"><tbody><tr><td>every block of the note keeps typing in order</td></tr></tbody></table></div>"#,
            &[
                ([0.0, 0.0, 200.0, 62.0], [200, 62, 200, 62]),
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([50.0, 0.0, 150.0, 62.0], [150, 62, 150, 62]),
                ([50.0, 0.0, 150.0, 62.0], [150, 62, 150, 62]),
                ([50.0, 0.0, 150.0, 62.0], [150, 62, 150, 62]),
                ([50.0, 0.0, 150.0, 62.0], [150, 62, 150, 62]),
            ],
        ),
        (
            r#"<div style="width: 100px"><i style="float: left; width: 50px; height: 50px"></i><div style="display: flow-root; width: 60px; height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 100.0, 60.0], [100, 60, 100, 60]),
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([0.0, 50.0, 60.0, 10.0], [60, 10, 60, 10]),
            ],
        ),
        (
            r#"<div style="width: 100px"><i style="float: left; width: 50px; height: 50px"></i><div style="display: flow-root; margin: 10px 20px; height: 10px"></div></div>"#,
            &[
                ([0.0, 10.0, 100.0, 10.0], [100, 10, 100, 50]),
                ([0.0, 10.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([50.0, 10.0, 30.0, 10.0], [30, 10, 30, 10]),
            ],
        ),
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><div style="display: flow-root; margin: 0 auto; width: 50px; height: 10px"></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 10.0], [200, 10, 200, 50]),
                ([0.0, 0.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([100.0, 0.0, 50.0, 10.0], [50, 10, 50, 10]),
            ],
        ),
        (
            r#"<div style="width: 200px"><i style="float: left; width: 20px; height: 10px"></i><i style="float: left; width: 20px; height: 60px; clear: left"></i><div style="display: flow-root"><span>every block of the note keeps typing in order</span></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 40.0], [200, 40, 200, 70]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 10.0, 20.0, 60.0], [20, 60, 20, 60]),
                ([20.0, 0.0, 180.0, 40.0], [180, 40, 180, 40]),
                ([20.0, 1.0, 150.94, 37.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn a_context_of_its_own_holds_its_floats() {
    check(&[
        (
            r#"<div><i style="float: left; width: 20px; height: 30px"></i></div><span>a</span>"#,
            &[
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 30]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([20.0, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="display: flow-root; padding: 3px"><i style="float: left; width: 20px; height: 30px; margin: 5px"></i></div><span>a</span>"#,
            &[
                ([0.0, 0.0, 640.0, 46.0], [640, 46, 640, 46]),
                ([8.0, 8.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 47.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="overflow: auto; height: 20px; width: 100px"><i style="float: left; width: 20px; height: 60px"></i></div>"#,
            &[
                ([0.0, 0.0, 100.0, 20.0], [85, 20, 85, 60]),
                ([0.0, 0.0, 20.0, 60.0], [20, 60, 20, 60]),
            ],
        ),
        (
            r#"<div style="display: inline-block"><i style="float: left; width: 20px; height: 30px"></i><i style="float: right; width: 20px; height: 10px"></i></div>"#,
            &[
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([20.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
            ],
        ),
        (
            r#"<table style="border-spacing: 0"><tbody><tr><td style="padding: 0"><i style="float: left; width: 20px; height: 30px"></i><i style="float: left; width: 20px; height: 10px"></i></td></tr></tbody></table>"#,
            &[
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 0.0, 40.0, 30.0], [40, 30, 40, 30]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([20.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
            ],
        ),
        (
            r#"<div style="position: absolute"><i style="float: left; width: 20px; height: 30px"></i><span>note</span></div>"#,
            &[
                ([0.0, 0.0, 49.2, 30.0], [49, 30, 49, 30]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([20.0, 1.0, 29.2, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn boxes_as_wide_as_their_content_have_room_for_floats() {
    check(&[
        (
            r#"<div style="float: left"><i style="float: left; width: 20px; height: 10px"></i><span>every note</span></div>"#,
            &[
                ([0.0, 0.0, 90.05, 20.0], [90, 20, 90, 20]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([20.0, 1.0, 70.05, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="float: left">every note<i style="float: left; width: 20px; height: 10px"></i><i style="float: right; width: 30px; height: 10px"></i></div>"#,
            &[
                ([0.0, 0.0, 120.05, 20.0], [120, 20, 120, 20]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([90.05, 0.0, 30.0, 10.0], [30, 10, 30, 10]),
            ],
        ),
        (
            r#"<div style="float: left"><i style="float: left; width: 20px; height: 10px"></i><i style="float: left; width: 30px; height: 10px; clear: left"></i></div>"#,
            &[
                ([0.0, 0.0, 30.0, 20.0], [30, 20, 30, 20]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 10.0, 30.0, 10.0], [30, 10, 30, 10]),
            ],
        ),
        (
            r#"<div style="float: left"><i style="float: left; width: 20px; height: 10px"></i><div>every note</div></div>"#,
            &[
                ([0.0, 0.0, 70.05, 40.0], [70, 40, 70, 40]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 0.0, 70.05, 40.0], [70, 40, 70, 40]),
            ],
        ),
        (
            r#"<div style="float: left"><i style="float: left; width: 20px; height: 10px"></i><div style="display: flow-root">every note</div></div>"#,
            &[
                ([0.0, 0.0, 90.05, 20.0], [90, 20, 90, 20]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([20.0, 0.0, 70.05, 20.0], [70, 20, 70, 20]),
            ],
        ),
        (
            r#"<div style="width: min-content"><i style="float: left; width: 20px; height: 10px"></i><span>every note</span></div>"#,
            &[
                ([0.0, 0.0, 36.69, 50.0], [37, 50, 37, 50]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 11.0, 36.69, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 60px"><div style="float: left"><span>every note</span> of</div></div>"#,
            &[
                ([0.0, 0.0, 60.0, 0.0], [60, 0, 60, 40]),
                ([0.0, 0.0, 60.0, 40.0], [60, 40, 60, 40]),
                ([0.0, 1.0, 36.69, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="float: left; width: min-content"><div style="width: 50%; height: 5px"></div>note</div>"#,
            &[
                ([0.0, 0.0, 29.2, 25.0], [29, 25, 29, 25]),
                ([0.0, 0.0, 14.59, 5.0], [15, 5, 15, 5]),
            ],
        ),
    ]);
}

#[test]
fn nested_blocks_share_floats() {
    check(&[
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><div style="margin: 10px 0 0 20px; padding: 5px"><span>every block of the note keeps typing in order</span></div></div>"#,
            &[
                ([0.0, 10.0, 200.0, 70.0], [200, 70, 200, 70]),
                ([0.0, 10.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([20.0, 10.0, 180.0, 70.0], [180, 70, 180, 70]),
                ([50.0, 16.0, 133.44, 57.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 200px"><div style="margin: 0 20px"><i style="float: right; width: 50px; height: 50px"></i></div><p><span>every block of the note keeps typing in order</span></p></div>"#,
            &[
                ([0.0, 15.0, 200.0, 60.0], [200, 60, 200, 60]),
                ([20.0, 15.0, 160.0, 0.0], [160, 0, 160, 50]),
                ([130.0, 15.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([0.0, 15.0, 200.0, 60.0], [200, 60, 200, 60]),
                ([0.0, 16.0, 117.59, 57.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 200px"><div style="width: 60px; margin: 0 auto"><i style="float: left; width: 10px; height: 40px"></i><span>a</span></div><span>b</span></div>"#,
            &[
                ([0.0, 0.0, 200.0, 40.0], [200, 40, 200, 40]),
                ([70.0, 0.0, 60.0, 20.0], [60, 20, 60, 40]),
                ([70.0, 0.0, 10.0, 40.0], [10, 40, 10, 40]),
                ([80.0, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
                ([80.0, 21.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 200px"><i style="float: left; width: 50px; height: 50px"></i><blockquote style="margin: 10px 30px"><p style="margin: 20px 0"><span>every note</span></p></blockquote></div>"#,
            &[
                ([0.0, 20.0, 200.0, 20.0], [200, 20, 200, 50]),
                ([0.0, 20.0, 50.0, 50.0], [50, 50, 50, 50]),
                ([30.0, 20.0, 140.0, 20.0], [140, 20, 140, 20]),
                ([30.0, 20.0, 140.0, 20.0], [140, 20, 140, 20]),
                ([50.0, 21.0, 70.05, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<ul style="width: 200px; margin: 0; padding-left: 40px"><i style="float: left; width: 50px; height: 30px"></i><li><span>every note</span></li><li><i style="float: left; width: 10px; height: 10px"></i><span>block</span></li></ul>"#,
            &[
                ([0.0, 0.0, 240.0, 40.0], [240, 40, 240, 40]),
                ([40.0, 0.0, 50.0, 30.0], [50, 30, 50, 30]),
                ([40.0, 0.0, 200.0, 20.0], [200, 20, 200, 20]),
                ([90.0, 1.0, 70.05, 17.0], [0, 0, 0, 0]),
                ([40.0, 20.0, 200.0, 20.0], [200, 20, 200, 20]),
                ([90.0, 20.0, 10.0, 10.0], [10, 10, 10, 10]),
                ([100.0, 21.0, 35.03, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 100px"><div style="height: 10px"><i style="float: left; width: 30px; height: 50px"></i></div><span>every note</span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 50.0], [100, 50, 100, 50]),
                ([0.0, 0.0, 100.0, 10.0], [100, 10, 100, 50]),
                ([0.0, 0.0, 30.0, 50.0], [30, 50, 30, 50]),
                ([30.0, 11.0, 36.69, 37.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn nothing_floats_in_flex_and_grid_boxes() {
    check(&[
        (
            r#"<div style="display: flex; width: 100px"><i style="float: right; width: 20px; height: 10px"></i><span style="clear: both; float: right">a</span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 20.0], [100, 20, 100, 20]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([20.0, 0.0, 8.34, 20.0], [8, 20, 8, 20]),
            ],
        ),
        (
            r#"<div style="display: grid; width: 100px"><i style="float: right; width: 20px; height: 10px"></i><span style="float: right">a</span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 30.0], [100, 30, 100, 30]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 10.0, 100.0, 20.0], [100, 20, 100, 20]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 20px; height: 10px; position: absolute"></i><span>a</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn generated_boxes_and_images_float() {
    check(&[
        (
            r#"<style>.b::before { content: ""; float: left; width: 30px; height: 25px } .a::after { content: ""; display: block; clear: both }</style><div class="b" style="width: 100px"><span>every note of</span></div>"#,
            &[
                ([0.0, 0.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([30.0, 1.0, 45.88, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<style>.b::before { content: ""; float: left; width: 30px; height: 25px } .a::after { content: ""; display: block; clear: both }</style><div class="a"><i style="float: left; width: 20px; height: 30px"></i></div><span>a</span>"#,
            &[
                ([0.0, 0.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 30]),
                ([0.0, 0.0, 20.0, 30.0], [20, 30, 20, 30]),
                ([0.0, 31.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 100px"><canvas width="30" height="25" style="float: right"></canvas><span>every note of</span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([70.0, 0.0, 30.0, 25.0], [30, 25, 30, 25]),
                ([0.0, 1.0, 45.88, 37.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 100px"><button style="float: right; width: 30px; height: 25px; padding: 0; border: 0"></button><span>every note of</span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([70.0, 0.0, 30.0, 25.0], [30, 25, 30, 25]),
                ([0.0, 1.0, 45.88, 37.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn negative_margins_pull_floats_out() {
    check(&[
        (
            r#"<div style="width: 100px; margin-left: 50px"><i style="float: left; width: 30px; height: 30px; margin-left: -30px"></i><span>note</span></div>"#,
            &[
                ([50.0, 0.0, 100.0, 20.0], [100, 20, 100, 30]),
                ([20.0, 0.0, 30.0, 30.0], [30, 30, 30, 30]),
                ([50.0, 1.0, 29.2, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 100px"><i style="float: left; width: 100px; height: 30px; margin-right: -100px"></i><i style="float: left; width: 20px; height: 20px"></i></div>"#,
            &[
                ([0.0, 0.0, 100.0, 0.0], [100, 0, 100, 30]),
                ([0.0, 0.0, 100.0, 30.0], [100, 30, 100, 30]),
                ([0.0, 0.0, 20.0, 20.0], [20, 20, 20, 20]),
            ],
        ),
        (
            r#"<div style="width: 100px"><i style="float: left; width: 70px; height: 30px"></i><i style="float: left; width: 40px; height: 20px; margin-left: -70px"></i></div>"#,
            &[
                ([0.0, 0.0, 100.0, 0.0], [100, 0, 100, 30]),
                ([0.0, 0.0, 70.0, 30.0], [70, 30, 70, 30]),
                ([0.0, 0.0, 40.0, 20.0], [40, 20, 40, 20]),
            ],
        ),
        (
            r#"<div style="height: 30px"></div><div style="width: 100px"><i style="float: left; width: 30px; height: 30px; margin-top: -20px"></i><span>note</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 30.0], [640, 30, 640, 30]),
                ([0.0, 30.0, 100.0, 20.0], [100, 20, 100, 20]),
                ([0.0, 10.0, 30.0, 30.0], [30, 30, 30, 30]),
                ([30.0, 31.0, 29.2, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="width: 100px"><i style="float: left; width: 30px; height: 40px; margin-bottom: -30px"></i><span>every note of</span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([0.0, 0.0, 30.0, 40.0], [30, 40, 30, 40]),
                ([0.0, 1.0, 66.69, 37.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}

#[test]
fn margins_and_clear_decide_where_floats_are() {
    check(&[
        (
            r#"<div><div><i style="float: right; width: 20px; height: 10px"></i></div></div><div style="padding: 10px"><div><i style="float: right; width: 20px; height: 10px"></i></div><div><div style="margin: 20px 10px; clear: right">b</div></div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 10]),
                ([0.0, 0.0, 640.0, 0.0], [640, 0, 640, 10]),
                ([620.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 0.0, 640.0, 80.0], [640, 80, 640, 80]),
                ([10.0, 10.0, 620.0, 0.0], [620, 0, 620, 10]),
                ([610.0, 10.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([10.0, 30.0, 620.0, 20.0], [620, 20, 620, 20]),
                ([20.0, 30.0, 600.0, 20.0], [600, 20, 600, 20]),
            ],
        ),
        (
            r#"<div style="margin: -10px 0 0"><div style="float: left"></div></div><div style="clear: both">a</div>"#,
            &[
                ([0.0, -10.0, 640.0, 0.0], [640, 0, 640, 0]),
                ([0.0, -10.0, 0.0, 0.0], [0, 0, 0, 0]),
                ([0.0, -10.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div><i style="float: right; width: 20px; height: 20px"></i><div style="width: 100%; display: flow-root; margin: 30px 0">a</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 40]),
                ([620.0, 0.0, 20.0, 20.0], [20, 20, 20, 20]),
                ([0.0, 20.0, 640.0, 20.0], [640, 20, 640, 20]),
            ],
        ),
        (
            r#"<div><i style="float: right; width: 20px; height: 20px"></i><div style="display: flow-root; margin: 10px 0">a</div></div>"#,
            &[
                ([0.0, 10.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([620.0, 10.0, 20.0, 20.0], [20, 20, 20, 20]),
                ([0.0, 10.0, 620.0, 20.0], [620, 20, 620, 20]),
            ],
        ),
        (
            r#"<div style="width: 200px">is<div style="float: right; margin: 10px; width: 170px"></div><div style="margin: 10px 20px; display: grid"></div></div>"#,
            &[
                ([0.0, 0.0, 200.0, 40.0], [200, 40, 200, 40]),
                ([20.0, 30.0, 170.0, 0.0], [170, 0, 170, 0]),
                ([20.0, 40.0, 160.0, 0.0], [160, 0, 160, 0]),
            ],
        ),
        (
            r#"<div style="width: 400px">every while in every every ever editor<div style="float: right; margin: 14px 8px; width: 50px; height: 48px"></div><div>again</div><div><div style="margin: 18px 16px; display: grid"><div style="height: 72px"></div></div></div></div>"#,
            &[
                ([0.0, 0.0, 400.0, 130.0], [400, 130, 400, 130]),
                ([342.0, 14.0, 50.0, 48.0], [50, 48, 50, 48]),
                ([0.0, 20.0, 400.0, 20.0], [400, 20, 400, 20]),
                ([0.0, 58.0, 400.0, 72.0], [400, 72, 400, 72]),
                ([16.0, 58.0, 318.0, 72.0], [318, 72, 318, 72]),
                ([16.0, 58.0, 318.0, 72.0], [318, 72, 318, 72]),
            ],
        ),
        (
            r#"<div><div style="width: 100px"><i style="float: right; width: 50px; height: 20px"></i></div><div style="width: max-content; display: flow-root">block</div></div>"#,
            &[
                ([0.0, 0.0, 640.0, 20.0], [640, 20, 640, 20]),
                ([0.0, 0.0, 100.0, 0.0], [100, 0, 100, 20]),
                ([50.0, 0.0, 50.0, 20.0], [50, 20, 50, 20]),
                ([0.0, 0.0, 35.03, 20.0], [35, 20, 35, 20]),
            ],
        ),
    ]);
}

#[test]
fn a_word_takes_the_float_in_it_along() {
    check(&[
        (
            r#"<div style="width: 128px">order note everythe every typing typing<i style="float: right; width: 38px; height: 10px"></i>a</div>"#,
            &[
                ([0.0, 0.0, 128.0, 80.0], [128, 80, 128, 80]),
                ([90.0, 60.0, 38.0, 10.0], [38, 10, 38, 10]),
            ],
        ),
        (
            r#"<div style="width: 90px">contin in<i style="float: left; width: 35px; height: 5px"></i>block and</div>"#,
            &[
                ([0.0, 0.0, 90.0, 60.0], [90, 60, 90, 60]),
                ([0.0, 20.0, 35.0, 5.0], [35, 5, 35, 5]),
            ],
        ),
        (
            r#"<div style="width: 200px">block continues typing keeps <span>every note</span> <i style="float: right; width: 128px; height: 10px"></i>xx</div>"#,
            &[
                ([0.0, 0.0, 200.0, 60.0], [200, 60, 200, 60]),
                ([0.0, 21.0, 70.05, 17.0], [0, 0, 0, 0]),
                ([72.0, 20.0, 128.0, 10.0], [128, 10, 128, 10]),
            ],
        ),
        (
            r#"<div style="width: 200px; white-space: nowrap"><i style="float: left; width: 50px; height: 10px"></i>every note keeps typing in order</div>"#,
            &[
                ([0.0, 0.0, 200.0, 20.0], [200, 20, 263, 20]),
                ([0.0, 0.0, 50.0, 10.0], [50, 10, 50, 10]),
            ],
        ),
        (
            r#"<div style="width: 100px"><div style="display: inline-block"><i style="float: left; width: 20px; height: 10px"></i></div>a</div>"#,
            &[
                ([0.0, 0.0, 100.0, 20.0], [100, 20, 100, 20]),
                ([0.0, 5.0, 20.0, 10.0], [20, 10, 20, 10]),
                ([0.0, 5.0, 20.0, 10.0], [20, 10, 20, 10]),
            ],
        ),
        (
            r#"<div style="width: 100px"><span style="margin-right: -8px"><i style="float: right; width: 20px; height: 10px"></i></span></div>"#,
            &[
                ([0.0, 0.0, 100.0, 20.0], [100, 20, 100, 20]),
                ([0.0, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
                ([80.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
            ],
        ),
        (
            r#"<div style="width: 100px">note <span style="margin-right: -30px">of <i style="float: right; width: 20px; height: 10px"></i></span>every typing</div>"#,
            &[
                ([0.0, 0.0, 100.0, 40.0], [100, 40, 100, 40]),
                ([33.38, 1.0, 16.69, 17.0], [0, 0, 0, 0]),
                ([80.0, 0.0, 20.0, 10.0], [20, 10, 20, 10]),
            ],
        ),
    ]);
}

#[test]
fn a_line_break_can_clear_floats() {
    check(&[
        (
            r#"<div><i style="float: left; width: 30px; height: 50px"></i>aa<br style="clear: both"></br>bb</div>"#,
            &[
                ([0.0, 0.0, 640.0, 70.0], [640, 70, 640, 70]),
                ([0.0, 0.0, 30.0, 50.0], [30, 50, 30, 50]),
                ([46.69, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 30px; height: 50px"></i><div>aa<br style="clear: both"></br></div></div><span>c</span>"#,
            &[
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([0.0, 0.0, 30.0, 50.0], [30, 50, 30, 50]),
                ([0.0, 0.0, 640.0, 50.0], [640, 50, 640, 50]),
                ([46.69, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
                ([0.0, 51.0, 7.5, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 30px; height: 50px"></i>aa<br></br><br clear="all"></br><span>bb</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 70.0], [640, 70, 640, 70]),
                ([0.0, 0.0, 30.0, 50.0], [30, 50, 30, 50]),
                ([46.69, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
                ([30.0, 21.0, 0.0, 17.0], [0, 0, 0, 0]),
                ([0.0, 51.0, 16.69, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div><i style="float: left; width: 30px; height: 50px"></i><span>a</span><br clear="right"></br><span>b</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 40.0], [640, 40, 640, 50]),
                ([0.0, 0.0, 30.0, 50.0], [30, 50, 30, 50]),
                ([30.0, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
                ([38.34, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
                ([30.0, 21.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
        (
            r#"<div style="direction: rtl"><i style="float: right; width: 30px; height: 50px"></i><span>a</span><br style="clear: inline-start"></br><span>b</span></div>"#,
            &[
                ([0.0, 0.0, 640.0, 70.0], [640, 70, 640, 70]),
                ([610.0, 0.0, 30.0, 50.0], [30, 50, 30, 50]),
                ([601.66, 1.0, 8.34, 17.0], [0, 0, 0, 0]),
                ([601.66, 1.0, 0.0, 17.0], [0, 0, 0, 0]),
                ([631.66, 51.0, 8.34, 17.0], [0, 0, 0, 0]),
            ],
        ),
    ]);
}
