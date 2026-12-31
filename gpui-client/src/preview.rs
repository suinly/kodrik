use super::{Feed, Task as Setup};
use gpui::prelude::FluentBuilder;
use gpui::*;
use wasm_bindgen::prelude::*;

#[derive(Default)]
struct Preview {
    x: f32,
    y: f32,
    gaze: f32,
    lift: f32,
    openness: f32,
    visible: bool,
    happy: bool,
}
#[wasm_bindgen]
pub struct Host {
    app: AsyncApp,
    view: Entity<Preview>,
    feeds: [Feed; 2],
    setup: Setup,
}
#[wasm_bindgen]
impl Host {
    pub fn place(
        &self,
        x: f32,
        y: f32,
        gaze: f32,
        lift: f32,
        openness: f32,
        visible: bool,
        happy: bool,
    ) {
        self.app.update(|cx| {
            self.view.update(cx, |v, cx| {
                *v = Preview {
                    x,
                    y,
                    gaze,
                    lift,
                    openness,
                    visible,
                    happy,
                };
                cx.notify()
            })
        })
    }
    pub fn event(&mut self, event: &str) -> bool {
        if !self.setup.advance(event) {
            return false;
        }
        let text = match self.setup {
            Setup::Waiting => {
                "Резервная копия готова. Для обновления нужно стереть память ESP32. Продолжить?"
            }
            Setup::Installing => "Устанавливаю прошивку и проверяю связь с сервером.",
            Setup::Done => {
                "Нода в сети. Обновил прошивку и проверил связь. На сервер уже пришли первые данные с датчика."
            }
            Setup::Cancelled => "Остановил настройку ESP32.",
            Setup::Backup => unreachable!(),
        };
        if self.setup != Setup::Installing {
            self.feeds[0].push(false, text);
        }
        self.feeds[1].push(false, if self.setup==Setup::Done {"Сервер подтвердил приём первого пакета. Теперь можно отключить плату от макбука и подать питание отдельно."}else{text});
        true
    }
    pub fn phase(&self) -> String {
        format!("{:?}", self.setup)
    }
    pub fn send(&mut self, thread: bool, text: &str) -> usize {
        self.feeds[thread as usize].send(text)
    }
    pub fn append(&mut self, thread: bool, id: usize, chunk: &str) {
        self.feeds[thread as usize].append(id, chunk)
    }
    pub fn count(&self, thread: bool) -> usize {
        self.feeds[thread as usize].rows.len()
    }
    pub fn text(&self, thread: bool, id: usize) -> String {
        self.feeds[thread as usize].rows[id].text.clone()
    }
    pub fn user(&self, thread: bool, id: usize) -> bool {
        self.feeds[thread as usize].rows[id].user
    }
}
#[wasm_bindgen]
extern "C" {
    fn ready(host: Host);
}
#[wasm_bindgen]
pub fn start() {
    gpui_platform::web_init();
    gpui_platform::single_threaded_web().run(open);
}
fn open(cx: &mut App) {
    cx.open_window(WindowOptions::default(), |_, cx| {
        let mut main = Feed::default();
        let mut branch = Feed::default();
        for feed in [&mut main, &mut branch] {
            feed.push(true, "Настрой новую ноду, которую я подключил к макбуку.");
        }
        main.push(false, "Нашёл ESP32. Сохраню старую прошивку и подключу плату к серверу.");
        main.push(true, "А как там мои сервисы?");
        main.push(false, "Все отвечают. Ночью перезапускался только сервер мониторинга. Сейчас он работает штатно.");
        branch.push(false, "Нашёл ESP32 на USB. Сохраняю текущую прошивку.");
        let view = cx.new(|_| Preview::default());
        ready(Host { app: cx.to_async(), view: view.clone(), feeds: [main, branch], setup: Setup::default() });
        view
    }).detach_and_log_err(cx);
}
fn gradient(a: u32, b: u32) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(rgb(a), 0.),
        linear_color_stop(rgb(b), 1.),
    )
    .into()
}
fn face(dx: f32, dy: f32, openness: f32, happy: bool) -> impl IntoElement + Styled {
    canvas(
        |_, _, _| (),
        move |bounds, _, w, _| {
            let origin = bounds.origin;
            let rect = |x, y, width, height| {
                Bounds::new(origin + point(px(x), px(y)), size(px(width), px(height)))
            };
            for (y, a, b) in [
                (4., 0xcad3f5, 0x91d7e3),
                (18., 0x91d7e3, 0x8aadf4),
                (32., 0x8aadf4, 0x7dc4e4),
            ] {
                w.paint_quad(fill(rect(-4., y, 50., 14.), gradient(a, b)));
            }
            let height = 1.5 + 6.5 * openness;
            for x in [10., 26.] {
                if happy {
                    // A short arch of overlapping round strokes per eye.
                    for i in -4..=4 {
                        let t = i as f32 / 4.;
                        let x = x + dx + 0.9 + 3. * t;
                        let y = 21. + dy + 3. * t * t;
                        w.paint_quad(
                            fill(rect(x, y, 2.7, 2.7), rgb(0x1e2030)).corner_radii(px(1.35)),
                        );
                    }
                } else {
                    w.paint_quad(
                        fill(
                            rect(x + dx, 24. + dy - height / 2., 4.5, height),
                            rgb(0x1e2030),
                        )
                        .corner_radii(px(2.)),
                    );
                }
                w.paint_quad(
                    fill(
                        rect(if x < 12. { 5. } else { 29. }, 29., 7., 3.5),
                        rgba(0xf5bde6aa),
                    )
                    .corner_radii(px(2.)),
                );
            }
        },
    )
    .size(px(52.))
}
impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .bg(rgb(0x8aadf4))
            .when(self.visible, |scene| {
                scene.child(
                    face(self.gaze, self.lift, self.openness, self.happy)
                        .absolute()
                        .left(px(self.x))
                        .top(px(self.y)),
                )
            })
    }
}
