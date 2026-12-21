import { useState } from "react";
import { Dialog } from "../components/Dialog";
// 读纯文本版：md 原文的 # / | / ** 等符号在等宽文本里会原样外露。
import projectLicense from "../licenses/MIT-License.txt?raw";
import notices from "../licenses/THIRD_PARTY_NOTICES.txt?raw";
import apache from "../licenses/Apache-2.0.txt?raw";
import mpl from "../licenses/MPL-2.0.txt?raw";

/**
 * 离线开源许可查看器：许可全文在构建时内联进前端包（Vite ?raw），
 * 随安装包分发，不依赖网络。安装包因此附带许可证副本，
 * 满足 Apache-2.0 §4 / MPL-2.0 随分发附带许可文本的要求。
 */
const DOCS = [
  { label: "本项目许可", text: projectLicense },
  { label: "组件清单", text: notices },
  { label: "Apache-2.0", text: apache },
  { label: "MPL-2.0", text: mpl },
];

export function LicenseDialog({ onClose }: { onClose: () => void }) {
  const [selected, setSelected] = useState(0);
  return (
    <Dialog title="开源许可" onClose={onClose} width={640}>
      <div className="row" style={{ gap: 6, marginBottom: 10, flexWrap: "wrap" }}>
        {DOCS.map((d, i) => (
          <button
            key={d.label}
            className={`btn sm${i === selected ? " primary" : ""}`}
            style={{ fontSize: 11, padding: "3px 9px" }}
            onClick={() => setSelected(i)}
          >
            {d.label}
          </button>
        ))}
      </div>
      <pre
        style={{
          maxHeight: "55vh",
          overflow: "auto",
          whiteSpace: "pre-wrap",
          wordBreak: "break-word",
          fontSize: 11,
          lineHeight: 1.5,
          margin: 0,
        }}
      >
        {DOCS[selected].text}
      </pre>
    </Dialog>
  );
}
