//! The panel and its pace with a page of fake time.

use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use cuprite_wire::{
    basic::{Capacitor0603, Resistor0603},
    circuit::CircuitBuilder,
    naming::NetLabel,
    spice::{
        SpiceDeck,
        cosim::{ControlCharacteristics, CosimDevice, DeviceModels},
    },
};

use crate::{
    WebPanel,
    host::{Host, Sample},
    pace::Pacer,
    probe,
};

/// A reading the page got, with the wall time it got it.
#[derive(Debug, Clone, PartialEq)]
struct Got {
    wall: f64,
    time: f64,
    reads: Vec<f64>,
    lag: f64,
    shifted: f64,
}

/// What [`Host::begin`] was given: the controls, the readings, the interval and the initial values.
type Begun = (Vec<String>, Vec<String>, f64, Vec<f64>);

/// A page whose clock only moves when the panel waits or works.
#[derive(Debug, Default)]
struct Page {
    clock: f64,
    /// The wall time each exchange takes (the simulation between read points).
    work: f64,
    /// The speeds to give, one per call; the last one stays.
    speeds: VecDeque<f64>,
    waits: Vec<f64>,
    begun: Vec<Begun>,
    /// The values the page set before the run, by control.
    start: Vec<(String, f64)>,
    /// Values to set from a simulated time on: (time, control, value).
    changes: Vec<(f64, usize, f64)>,
    got: Vec<Got>,
}

#[derive(Debug, Clone, Default)]
struct SharedPage(Rc<RefCell<Page>>);

impl Host for SharedPage {
    fn begin(&mut self, controls: &[String], reads: &[String], interval: f64, values: &mut [f64]) {
        let mut page = self.0.borrow_mut();
        page.begun
            .push((controls.to_vec(), reads.to_vec(), interval, values.to_vec()));
        for (name, value) in page.start.clone() {
            let index = controls.iter().position(|c| *c == name).unwrap();
            values[index] = value;
        }
    }

    fn speed(&mut self) -> f64 {
        let mut page = self.0.borrow_mut();
        if page.speeds.len() > 1 {
            page.speeds.pop_front().unwrap()
        } else {
            page.speeds.front().copied().unwrap_or(f64::INFINITY)
        }
    }

    fn now(&mut self) -> f64 {
        self.0.borrow().clock
    }

    fn wait(&mut self, seconds: f64) {
        let mut page = self.0.borrow_mut();
        page.waits.push(seconds);
        page.clock += seconds;
    }

    fn exchange(&mut self, sample: &Sample<'_>, values: &mut [f64]) {
        let mut page = self.0.borrow_mut();
        let got = Got {
            wall: page.clock,
            time: sample.time,
            reads: sample.reads.to_vec(),
            lag: sample.lag,
            shifted: sample.shifted,
        };
        page.got.push(got);
        for &(time, control, value) in &page.changes {
            if sample.time >= time {
                values[control] = value;
            }
        }
        page.clock += page.work;
    }
}

/// The panel: the control `vin` (from 1 V, 0.1 ms transitions) through 10 kohm into 100 nF, and a
/// probe on that node.
fn panel_device() -> CosimDevice {
    CosimDevice::new("panel")
        .control("vin", ControlCharacteristics::new(1e-4).with_initial(1.0))
        .input("out", probe())
}

/// The RC circuit of the panel, run for `stop` seconds.
fn deck(stop: f64) -> SpiceDeck {
    let mut circuit = CircuitBuilder::new();
    let panel = circuit.instantiate_part(panel_device());
    let resistor = circuit.instantiate_part(Resistor0603::new("10k"));
    let capacitor = circuit.instantiate_part(Capacitor0603::new("100n"));
    circuit.connect(panel["vin"], resistor["1"]);
    circuit.connect(resistor["2"], capacitor["1"]);
    circuit.connect(resistor["2"], panel["out"]);
    circuit.label(resistor["2"], NetLabel::local("OUT"));
    for gnd in [panel[CosimDevice::GND], capacitor["2"]] {
        circuit.label(gnd, NetLabel::global("GND"));
    }
    circuit
        .build(&())
        .to_netlist()
        .unwrap()
        .to_spice()
        .unwrap()
        .deck()
        .control([format!("tran 10u {stop}")])
}

fn run(page: &SharedPage, interval: f64, stop: f64) {
    let mut panel = WebPanel::with_host(&panel_device(), interval, Box::new(page.clone()));
    deck(stop)
        .run_with(DeviceModels::new().with("panel", &mut panel))
        .unwrap();
}

/// The readings come at every multiple of the interval; the values set before the run ramp in at
/// time 0, and a value changed during the run at the next read point.
#[test]
fn test_reads_and_controls() {
    let page = SharedPage::default();
    page.0.borrow_mut().start = vec![("vin".into(), 1.5)];
    page.0.borrow_mut().changes = vec![(2.9e-3, 0, 2.0)];
    run(&page, 1e-3, 10e-3);
    let page = page.0.borrow();
    assert_eq!(
        page.begun,
        vec![(
            vec!["vin".to_string()],
            vec!["vin".to_string(), "out".to_string()],
            1e-3,
            vec![1.0]
        )]
    );
    let times: Vec<f64> = page.got.iter().map(|got| got.time).collect();
    assert_eq!(times.len(), 11, "{times:?}");
    for (k, time) in times.iter().enumerate() {
        assert!((time - k as f64 * 1e-3).abs() < 1e-9, "{times:?}");
    }
    let vin = |k: usize| page.got[k].reads[0];
    // The operating point has the initial value; the value set before the run from time 0 on.
    assert!((vin(0) - 1.0).abs() < 1e-6, "{}", vin(0));
    assert!((vin(1) - 1.5).abs() < 1e-6, "{}", vin(1));
    // Taken at the read point at 3 ms, ramping for 0.1 ms.
    assert!((vin(3) - 1.5).abs() < 1e-6, "{}", vin(3));
    assert!((vin(4) - 2.0).abs() < 1e-6, "{}", vin(4));
    // The RC (1 ms) follows.
    let out = |k: usize| page.got[k].reads[1];
    assert!((out(0) - 1.0).abs() < 1e-6, "{}", out(0));
    assert!(out(10) > 1.95 && out(10) < 2.0, "{}", out(10));
}

/// At speed 1, each reading is handed to the page at its time, after waiting for it.
#[test]
fn test_paced_run() {
    let page = SharedPage::default();
    {
        let mut page = page.0.borrow_mut();
        page.speeds = [1.0].into();
        page.work = 0.2e-3;
    }
    run(&page, 1e-3, 5e-3);
    let page = page.0.borrow();
    for got in &page.got {
        assert!((got.wall - got.time).abs() < 1e-9, "{got:?}");
        assert!(got.lag < 1e-12 && got.shifted == 0.0, "{got:?}");
    }
    assert_eq!(page.got.len(), 6);
    // The work of the last exchange follows its wait.
    assert!((page.clock - 5.2e-3).abs() < 1e-9, "{}", page.clock);
}

/// Steps the pacer through `points` of (simulated time, wall time it is reached).
fn pace(pacer: &mut Pacer, page: &SharedPage, points: &[(f64, f64)]) -> Vec<(f64, f64, f64)> {
    let mut result = Vec::new();
    for &(time, wall) in points {
        page.0.borrow_mut().clock = wall;
        let mut host = page.clone();
        pacer.pace(time, &mut host);
        result.push((page.0.borrow().clock, pacer.lag(), pacer.shifted()));
    }
    result
}

fn close(a: &[(f64, f64, f64)], b: &[(f64, f64, f64)]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            (x.0 - y.0).abs() < 1e-12 && (x.1 - y.1).abs() < 1e-12 && (x.2 - y.2).abs() < 1e-12
        })
}

/// A late point within the limit is reported; one beyond it moves the pace on by its lag.
#[test]
fn test_lag_moves_the_pace() {
    let page = SharedPage::default();
    page.0.borrow_mut().speeds = [2.0].into();
    let mut pacer = Pacer::new(0.2);
    // At speed 2, the time 1 s is due 0.5 s after the start, at wall time 10.5.
    let got = pace(
        &mut pacer,
        &page,
        &[
            (0.0, 10.0),
            (1.0, 10.1),
            (2.0, 11.1),
            (3.0, 12.0),
            (4.0, 12.3),
        ],
    );
    let expected = [
        (10.0, 0.0, 0.0),
        // Waits 0.4 s.
        (10.5, 0.0, 0.0),
        // 0.1 s late: reported.
        (11.1, 0.1, 0.0),
        // 0.5 s late: the pace moves on by 0.5 s.
        (12.0, 0.0, 0.5),
        // Due at 12.0 + 0.5.
        (12.5, 0.0, 0.5),
    ];
    assert!(close(&got, &expected), "{got:?}");
}

/// A change of the speed counts from the point it is seen at; a pause waits, and is not lag.
#[test]
fn test_speed_change_and_pause() {
    let page = SharedPage::default();
    let mut pacer = Pacer::new(0.2);
    // One speed per call: (0 s) 1; (1 s) 1, 0, 0, 4 (looked at after each wait), 4.
    page.0.borrow_mut().speeds = [1.0, 1.0, 0.0, 0.0, 4.0, 4.0].into();
    let got = pace(&mut pacer, &page, &[(0.0, 0.0), (1.0, 0.5), (2.0, 5.0)]);
    let waits = page.0.borrow().waits.clone();
    // Waits for 1 s until 1.0, sees the pause twice (0.1 s each), resumes at 1.2 with speed 4.
    assert_eq!(waits.len(), 3, "{waits:?}");
    assert!((waits[0] - 0.5).abs() < 1e-12 && waits[1] == 0.1 && waits[2] == 0.1);
    // The time 2 s is due 0.25 s after 1.2; the point at 5.0 is 3.55 s late.
    let expected = [(0.0, 0.0, 0.0), (1.2, 0.0, 0.0), (5.0, 0.0, 3.55)];
    assert!(close(&got, &expected), "{got:?}");
}

/// An infinite speed never waits.
#[test]
fn test_infinite_speed() {
    let page = SharedPage::default();
    page.0.borrow_mut().speeds = [f64::INFINITY].into();
    let mut pacer = Pacer::new(0.2);
    let got = pace(&mut pacer, &page, &[(0.0, 0.0), (10.0, 0.0)]);
    assert!(close(&got, &[(0.0, 0.0, 0.0), (0.0, 0.0, 0.0)]), "{got:?}");
    assert!(page.0.borrow().waits.is_empty());
}

#[test]
#[should_panic(expected = "runs only in WebAssembly")]
fn test_native_panel_panics() {
    let _ = WebPanel::new(&panel_device(), 1e-3);
}
