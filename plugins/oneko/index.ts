import { draw, viewport } from "@api/Overlay";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

// The cat of https://github.com/adryd325/oneko.js, its moves and its sprite sheet.
const SHEET = "https://raw.githubusercontent.com/adryd325/oneko.js/14bab15a755d0e35cd4ae19c931d96d306f99f42/oneko.gif";
const SPEED = 10;
const SIZE = 32;

const SPRITES: Record<string, [column: number, row: number][]> = {
    idle: [[3, 3]],
    alert: [[7, 3]],
    scratchSelf: [[5, 0], [6, 0], [7, 0]],
    scratchWallN: [[0, 0], [0, 1]],
    scratchWallS: [[7, 1], [6, 2]],
    scratchWallE: [[2, 2], [2, 3]],
    scratchWallW: [[4, 0], [4, 1]],
    tired: [[3, 2]],
    sleeping: [[2, 0], [2, 1]],
    N: [[1, 2], [1, 3]],
    NE: [[0, 2], [0, 3]],
    E: [[3, 0], [3, 1]],
    SE: [[5, 1], [5, 2]],
    S: [[6, 3], [7, 2]],
    SW: [[5, 3], [6, 1]],
    W: [[4, 2], [4, 3]],
    NW: [[1, 0], [1, 1]],
};

definePlugin({
    name: "oneko",
    description: "cat follow mouse (real)",
    tags: ["Fun", "Appearance"],
    authors: [Devs.Ven, Devs.adryd],
    isVencord: true,

    start() {
        let x = SIZE, y = SIZE;
        let frame = 0, idleTime = 0, idleFrame = 0;
        let idleAnimation: string | null = null;
        let drawn = "";

        const idle = (width: number, height: number): [string, number] => {
            idleTime++;
            // About every 20 seconds.
            if (idleTime > 10 && idleAnimation === null && Math.floor(Math.random() * 200) === 0) {
                const animations = ["sleeping", "scratchSelf"];
                if (x < SIZE) animations.push("scratchWallW");
                if (y < SIZE) animations.push("scratchWallN");
                if (x > width - SIZE) animations.push("scratchWallE");
                if (y > height - SIZE) animations.push("scratchWallS");
                idleAnimation = animations[Math.floor(Math.random() * animations.length)];
            }
            if (idleAnimation === null) return ["idle", 0];
            const sleeping = idleAnimation === "sleeping";
            const shown: [string, number] = sleeping
                ? idleFrame < 8 ? ["tired", 0] : ["sleeping", Math.floor(idleFrame / 4)]
                : [idleAnimation, idleFrame];
            if (idleFrame > (sleeping ? 192 : 9)) {
                idleAnimation = null;
                idleFrame = 0;
            } else {
                idleFrame++;
            }
            return shown;
        };

        const step = (width: number, height: number, mouseX: number, mouseY: number): [string, number] => {
            frame++;
            const dx = x - mouseX, dy = y - mouseY;
            const distance = Math.hypot(dx, dy);
            if (distance < 48) return idle(width, height);
            idleAnimation = null;
            idleFrame = 0;
            if (idleTime > 1) {
                // Waits a moment after noticing the mouse.
                idleTime = Math.min(idleTime, 7) - 1;
                return ["alert", 0];
            }
            const direction = (dy / distance > 0.5 ? "N" : dy / distance < -0.5 ? "S" : "")
                + (dx / distance > 0.5 ? "W" : dx / distance < -0.5 ? "E" : "");
            x = Math.min(Math.max(16, x - dx / distance * SPEED), width - 16);
            y = Math.min(Math.max(16, y - dy / distance * SPEED), height - 16);
            return [direction, frame];
        };

        setInterval(() => {
            const view = viewport();
            if (!view) return;
            const [name, index] = step(view.width, view.height, view.x, view.y);
            const [column, row] = SPRITES[name][index % SPRITES[name].length];
            const key = `${x} ${y} ${column} ${row}`;
            if (key === drawn) return;
            drawn = key;
            draw([{ x: x - 16, y: y - 16, size: SIZE, sprite: { url: SHEET, columns: 8, rows: 4, column, row } }]);
        }, 100);
    },
});
