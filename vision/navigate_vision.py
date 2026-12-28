#!/usr/bin/env python3
"""navigate-vision: riconoscimento oggetti delle telecamere di Navigate Core Major con l'acceleratore Hailo.

Un servizio a parte dal core, così il core non dipende dal software dell'Hailo e il riconoscimento può girare
anche su un'altra macchina. Parla solo con il core, in HTTP:

  GET  /api/v1/vision/cameras           le telecamere con il riconoscimento acceso (Setup → Telecamere)
  GET  /api/v1/cameras/<id>/live        le loro immagini (MJPEG), già senza password
  POST /api/v1/cameras/<id>/objects     gli oggetti trovati: [{label, name, score, box, important}],
                                        box = (x0, y0, x1, y1) da 0 a 1 dell'immagine
  POST /api/v1/vision/status            lo stato del servizio: modello, Hailo sì/no, errore

Il modello: un .hef in /var/lib/navigate-vision/models (il nostro, addestrato come in training/README.md) vince sui
modelli del pacchetto hailo-models. Le sue classi stanno in un .json con lo stesso nome:
  {"names": ["boat", "ship", ...], "it": {"boat": "barca", ...}, "important": ["person", ...]}
Senza il .json le classi sono le 80 di COCO.

Senza Hailo il servizio resta acceso e lo dice al core, che lo mostra nella pagina; il video va lo stesso.
È un aiuto a vedere, non un sistema di sicurezza.

Il rilevatore YOLO + NMS sull'Hailo viene dal servizio telecamera di NavPlotter Linux (stessi modelli).
"""
import argparse
import glob
import json
import logging
import os
import threading
import time
import urllib.error
import urllib.request

log = logging.getLogger("navigate-vision")

COCO = ("person bicycle car motorcycle airplane bus train truck boat traffic-light fire-hydrant stop-sign "
        "parking-meter bench bird cat dog horse sheep cow elephant bear zebra giraffe backpack umbrella handbag tie "
        "suitcase frisbee skis snowboard sports-ball kite baseball-bat baseball-glove skateboard surfboard "
        "tennis-racket bottle wine-glass cup fork knife spoon bowl banana apple sandwich orange broccoli carrot "
        "hot-dog pizza donut cake chair couch potted-plant bed dining-table toilet tv laptop mouse remote keyboard "
        "cell-phone microwave oven toaster sink refrigerator book clock vase scissors teddy-bear hair-drier "
        "toothbrush").split()
LABELS_IT = {"person": "persona", "boat": "barca", "bird": "uccello", "surfboard": "tavola", "kite": "aquilone",
             "sports-ball": "palla", "bottle": "bottiglia", "airplane": "aereo", "dog": "cane",
             "ship": "nave", "sailboat": "barca a vela", "buoy": "boa", "obstacle": "ostacolo"}
IMPORTANT = {"person", "boat"}

MODELS = "/var/lib/navigate-vision/models"
HEF_PATHS = ["/usr/share/hailo-models/yolov8m_h8.hef", "/usr/share/hailo-models/yolov8s_h8.hef",
             "/usr/share/hailo-models/yolov11s_h8.hef", "/usr/share/hailo-models/yolov8s_h8l.hef",
             "/usr/share/hailo-models/yolov6n_h8.hef", "/usr/share/hailo-models/yolov8s.hef"]
DETECTOR_RETRY_S = 30.0


class Labels:
    """Nomi delle classi del modello, i loro nomi italiani e quelle che contano in mare (in rosso)."""

    def __init__(self, names=COCO, it=None, important=None):
        self.names = list(names)
        self.it = dict(LABELS_IT if it is None else {**LABELS_IT, **it})
        self.important = set(IMPORTANT if important is None else important)

    @classmethod
    def for_model(cls, hef):
        path = os.path.splitext(hef)[0] + ".json" if hef else None
        if not path or not os.path.exists(path):
            return cls()
        with open(path) as f:
            j = json.load(f)
        return cls(j["names"], j.get("it", {}), j.get("important", []))

    def name(self, label):
        return self.it.get(label, label)


def find_hef(setting, models_dir=MODELS):
    if setting and setting != "auto":
        return setting if os.path.exists(setting) else None
    own = sorted(glob.glob(os.path.join(models_dir, "*.hef")), key=os.path.getmtime)
    if own:
        return own[-1]          # il nostro modello, il più nuovo
    for p in HEF_PATHS:
        if os.path.exists(p):
            return p
    found = sorted(glob.glob("/usr/share/hailo-models/yolo*.hef"))
    return found[0] if found else None


class HailoDetector:
    """YOLO con NMS sull'Hailo. detect(rgb) -> [(label, score, box)], box = (x0, y0, x1, y1) da 0 a 1."""

    hailo = True

    def __init__(self, hef, labels=None):
        import numpy as np
        from hailo_platform import VDevice, FormatType, HailoSchedulingAlgorithm
        self.np = np
        self.labels = labels or Labels()
        params = VDevice.create_params()
        params.scheduling_algorithm = HailoSchedulingAlgorithm.ROUND_ROBIN
        self.vdevice = VDevice(params)
        self.model = self.vdevice.create_infer_model(hef)
        self.model.output().set_format_type(FormatType.FLOAT32)
        self.configured = self.model.configure().__enter__()
        self.h, self.w = self.model.input().shape[:2]
        self.out_shape = self.model.output().shape
        self.name = os.path.basename(hef)

    def detect(self, rgb, min_score=0.4):
        np = self.np
        import cv2
        fh, fw = rgb.shape[:2]
        # l'immagine entra nel modello senza cambiare proporzioni, con bordi grigi
        k = min(self.w / fw, self.h / fh)
        nw, nh = int(fw * k), int(fh * k)
        px, py = (self.w - nw) // 2, (self.h - nh) // 2
        inp = np.full((self.h, self.w, 3), 114, dtype=np.uint8)
        inp[py:py + nh, px:px + nw] = cv2.resize(rgb, (nw, nh))
        bindings = self.configured.create_bindings()
        bindings.input().set_buffer(inp)
        out = np.empty(self.out_shape, dtype=np.float32)
        bindings.output().set_buffer(out)
        self.configured.run([bindings], 2000)
        return self._parse(bindings.output().get_buffer(), fw, fh, k, px, py, min_score)

    def per_class(self, result):
        """Il risultato dell'NMS come lista di (y0, x0, y1, x1, score) per classe. A seconda della versione di
        HailoRT arriva come lista di array, o come un buffer unico: per ogni classe il numero di riquadri, poi 5
        valori ciascuno."""
        np = self.np
        if isinstance(result, (list, tuple)):
            return [np.asarray(c).reshape(-1, 5) for c in result]
        flat, i, classes = np.asarray(result).reshape(-1), 0, []
        while i < len(flat) and len(classes) < len(self.labels.names):
            n = int(flat[i])
            classes.append(flat[i + 1:i + 1 + 5 * n].reshape(-1, 5))
            i += 1 + 5 * n
        return classes

    def _parse(self, result, fw, fh, k, px, py, min_score):
        found = []
        for cls, boxes in enumerate(self.per_class(result)):
            for y0, x0, y1, x1, score in boxes:
                if score < min_score or cls >= len(self.labels.names):
                    continue
                box = tuple(min(1.0, max(0.0, float(v))) for v in (
                    (x0 * self.w - px) / k / fw, (y0 * self.h - py) / k / fh,
                    (x1 * self.w - px) / k / fw, (y1 * self.h - py) / k / fh))
                found.append((self.labels.names[cls], float(score), box))
        return found


class FakeDetector:
    """Per le prove senza Hailo: una "barca" che attraversa l'immagine e una "boa" ferma."""

    hailo = False
    name = "finto"

    def __init__(self):
        self.labels = Labels(["boat", "buoy"], important=["boat"])
        self.t0 = time.monotonic()

    def detect(self, rgb, min_score=0.4):
        x = ((time.monotonic() - self.t0) * 0.08) % 0.8
        return [("boat", 0.87, (x, 0.42, x + 0.18, 0.62)), ("buoy", 0.55, (0.70, 0.55, 0.74, 0.63))]


class Feed:
    """Legge il flusso MJPEG di una telecamera dal core in un thread suo e tiene solo l'immagine più nuova."""

    def __init__(self, core, cam_id):
        self.url = "%s/api/v1/cameras/%s/live" % (core, urllib.request.quote(cam_id))
        self.id = cam_id
        self.lock = threading.Lock()
        self.jpeg, self.seq, self.error = None, 0, None
        self.running = True
        threading.Thread(target=self._run, name="feed-" + cam_id, daemon=True).start()

    def _run(self):
        while self.running:
            try:
                with urllib.request.urlopen(self.url, timeout=15) as r:
                    self.error = None
                    while self.running:
                        n = 0
                        while True:     # intestazione della parte, fino alla riga vuota
                            line = r.readline()
                            if not line:
                                raise EOFError("flusso chiuso")
                            line = line.strip()
                            if not line and n:
                                break
                            if line.lower().startswith(b"content-length:"):
                                n = int(line.split(b":", 1)[1])
                        data = r.read(n)
                        with self.lock:
                            self.jpeg, self.seq = data, self.seq + 1
            except Exception as e:      # telecamera spenta, core riavviato: si riprova
                self.error = str(e)
                time.sleep(3)

    def latest(self):
        with self.lock:
            return self.seq, self.jpeg

    def stop(self):
        self.running = False


def post(core, path, obj):
    req = urllib.request.Request(core + path, data=json.dumps(obj).encode(), method="POST",
                                 headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=5) as r:
        r.read()


def get(core, path):
    with urllib.request.urlopen(core + path, timeout=5) as r:
        return json.load(r)


class Vision:
    def __init__(self, args):
        self.args = args
        self.detector = None
        self.error = None
        self.tried = 0.0
        self.feeds = {}
        self.fps = {}
        self.temp, self.temp_at = None, 0.0

    def load_detector(self):
        self.tried = time.monotonic()
        if self.args.fake:
            self.detector = FakeDetector()
            return
        hef = find_hef(self.args.hef, self.args.models)
        if hef is None:
            self.error = "nessun modello Hailo (.hef): sudo apt install hailo-all"
            return
        try:
            self.detector = HailoDetector(hef, Labels.for_model(hef))
            self.error = None
            log.info("Hailo pronto: %s (%d classi)", hef, len(self.detector.labels.names))
        except Exception as e:
            error = "Hailo: %s" % e
            if error != self.error:
                log.warning("niente riconoscimento: %s", error)
            self.error = error

    def chip_temp(self):
        """Temperatura dell'Hailo (°C), ogni 30 secondi; None se non si legge."""
        d = self.detector
        if not (d and d.hailo):
            self.temp = None
            return None
        now = time.monotonic()
        if now - self.temp_at >= 30:
            self.temp_at = now
            try:
                dev = d.vdevice.get_physical_devices()[0]
                self.temp = round(float(dev.control.get_chip_temperature().ts0_temperature), 1)
            except Exception as e:
                log.debug("temperatura Hailo non letta: %s", e)
                self.temp = None
        return self.temp

    def status(self):
        d = self.detector
        try:
            post(self.args.core, "/api/v1/vision/status", {
                "hailo": bool(d and d.hailo), "model": d.name if d else None, "error": self.error,
                "cameras": sorted(self.feeds), "temp": self.chip_temp(),
                "fps": round(sum(f[2] for f in self.fps.values()), 1)})
        except Exception as e:
            log.debug("core non raggiungibile: %s", e)

    def sync_cameras(self):
        try:
            want = {c["id"] for c in get(self.args.core, "/api/v1/vision/cameras").get("cameras", [])}
        except Exception as e:
            log.debug("core non raggiungibile: %s", e)
            return
        for cid in list(self.feeds):
            if cid not in want:
                self.feeds.pop(cid).stop()
                log.info("telecamera %s: riconoscimento spento", cid)
        for cid in want - set(self.feeds):
            self.feeds[cid] = Feed(self.args.core, cid)
            log.info("telecamera %s: riconoscimento acceso", cid)

    def run(self):
        import cv2
        last_sync, done = 0.0, {}
        while True:
            now = time.monotonic()
            if now - last_sync > 5:
                last_sync = now
                self.sync_cameras()
                if self.detector is None and now - self.tried > DETECTOR_RETRY_S:
                    self.load_detector()
                self.status()
            work = False
            for cid, feed in list(self.feeds.items()):
                seq, jpg = feed.latest()
                if jpg is None or seq == done.get(cid) or self.detector is None:
                    continue
                done[cid], work = seq, True
                img = cv2.imdecode(__import__("numpy").frombuffer(jpg, dtype="uint8"), cv2.IMREAD_COLOR)
                if img is None:
                    continue
                t = time.monotonic()
                try:
                    found = self.detector.detect(cv2.cvtColor(img, cv2.COLOR_BGR2RGB), self.args.min_score)
                except Exception as e:
                    self.error = "Hailo: %s" % e
                    log.warning("riconoscimento fermo: %s", e)
                    self.detector = None
                    continue
                f = self.fps.get(cid, (t, 0, 0.0))
                n = f[1] + 1
                self.fps[cid] = (t, 0, n / (t - f[0])) if t - f[0] >= 2 else (f[0], n, f[2])
                labels = self.detector.labels
                objs = [{"label": l, "name": labels.name(l), "score": round(s, 2),
                         "box": [round(v, 4) for v in b], "important": l in labels.important}
                        for l, s, b in found]
                try:
                    post(self.args.core, "/api/v1/cameras/%s/objects" % urllib.request.quote(cid),
                         {"objects": objs, "model": self.detector.name, "fps": round(self.fps[cid][2], 1)})
                except Exception as e:
                    log.debug("oggetti non mandati: %s", e)
            if not work:
                time.sleep(0.03)


def main():
    ap = argparse.ArgumentParser(prog="navigate-vision", description=__doc__.splitlines()[0])
    ap.add_argument("--core", default=os.environ.get("NAVIGATE_CORE", "http://127.0.0.1:8080"))
    ap.add_argument("--hef", default="auto", help="modello Hailo (.hef), oppure auto")
    ap.add_argument("--models", default=MODELS, help="cartella dei modelli nostri")
    ap.add_argument("--min-score", type=float, default=0.4)
    ap.add_argument("--fake", action="store_true", help="rilevatore finto, per le prove senza Hailo")
    ap.add_argument("--debug", action="store_true")
    args = ap.parse_args()
    args.core = args.core.rstrip("/")
    logging.basicConfig(level=logging.DEBUG if args.debug else logging.INFO,
                        format="%(levelname)s %(name)s: %(message)s")
    log.info("core: %s", args.core)
    Vision(args).run()


if __name__ == "__main__":
    main()
