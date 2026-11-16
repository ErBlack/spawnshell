import { GRID_SIZE } from "./grid-size.ts";
import type { Grid } from "./load-grid.ts";

export function drawGrid(context: CanvasRenderingContext2D, grid: Grid) {
  const { width, height } = context.canvas;
  const cellWidth = width / GRID_SIZE.columns;
  const cellHeight = height / GRID_SIZE.rows;
  context.clearRect(0, 0, width, height);
  context.font = 'bold 100px "Fira Code"';
  const advance = context.measureText("0").width / 100;
  context.font = `bold ${cellWidth / advance}px "Fira Code"`;
  context.textAlign = "center";
  context.textBaseline = "alphabetic";
  const { fontBoundingBoxAscent: ascent, fontBoundingBoxDescent: descent } =
    context.measureText("0");
  const baseline = (cellHeight - ascent - descent) / 2 + ascent;
  grid.forEach((cells, row) => {
    cells.forEach((cell, column) => {
      if (!cell) return;
      const x = column * cellWidth;
      const y = row * cellHeight;
      if (cell.bg) {
        context.fillStyle = cell.bg;
        context.fillRect(x, y, cellWidth + 0.5, cellHeight + 0.5);
      }
      context.fillStyle = cell.fg;
      if (cell.char === "▀")
        context.fillRect(x, y, cellWidth + 0.5, cellHeight / 2 + 0.5);
      else if (cell.char === "▄")
        context.fillRect(
          x,
          y + cellHeight / 2,
          cellWidth + 0.5,
          cellHeight / 2 + 0.5,
        );
      else if (cell.char === "█")
        context.fillRect(x, y, cellWidth + 0.5, cellHeight + 0.5);
      else if (cell.char !== " ") {
        context.fillText(cell.char, x + cellWidth / 2, y + baseline);
      }
    });
  });
}
