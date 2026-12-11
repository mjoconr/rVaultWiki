import { useState } from "react";
import { Modal } from "./Modal";

export function InsertTableDialog(p: { onInsert: (rows: number, cols: number) => void; onClose: () => void }) {
  const [rows, setRows] = useState(3);
  const [cols, setCols] = useState(3);
  return (
    <Modal title="Insert Table" onClose={p.onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          p.onInsert(rows, cols);
        }}
      >
        <div className="row">
          <label>
            Rows
            <input type="number" min={1} max={50} value={rows} onChange={(e) => setRows(Number(e.target.value))} autoFocus />
          </label>
          <label>
            Columns
            <input type="number" min={1} max={20} value={cols} onChange={(e) => setCols(Number(e.target.value))} />
          </label>
        </div>
        <div className="row end">
          <button type="button" onClick={p.onClose}>
            Cancel
          </button>
          <button className="primary" type="submit">
            Insert
          </button>
        </div>
      </form>
    </Modal>
  );
}
