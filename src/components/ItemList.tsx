import { memo, useEffect, useMemo, useRef } from "react";
import type { Label, SortMode, VaultItem } from "../types";
import { iconBg, itemIcon, labelColorCss } from "../utils";
import { Icon } from "./icons";
import { SelectMenu } from "./SelectMenu";

const SORT_LABELS: Record<SortMode, string> = {
  CREATED: "最近创建",
  UPDATED: "最近更新",
  TITLE: "标题",
};

type Props = {
  items: VaultItem[];
  allLabels: Label[];
  sectionTitle: string;
  query: string;
  onQuery: (q: string) => void;
  selectedId: string | null;
  onSelect: (id: string) => void;
  onNew: () => void;
  /** 行内收藏按钮：点击即生效（对齐手机端） */
  onToggleFavorite: (item: VaultItem) => void;
  sortMode: SortMode;
  sortAsc: boolean;
  onChangeSort: (m: SortMode) => void;
  /** 同步瞬时状态（对齐手机端 3 秒状态文本，显示在分类标题右侧） */
  syncText?: string | null;
  /** 搜索是否包含密码字段（提示语随设置变化，对齐手机端） */
  searchPasswords?: boolean;
};

function ItemListInner({
  items,
  allLabels,
  sectionTitle,
  query,
  onQuery,
  selectedId,
  onSelect,
  onNew,
  sortMode,
  sortAsc,
  onChangeSort,
  syncText,
  searchPasswords,
  onToggleFavorite,
}: Props) {
  // 标签查找从 O(条目×标签) 的 find 换成 O(1) 查表
  const labelById = useMemo(
    () => new Map(allLabels.map((l) => [l.id, l] as const)),
    [allLabels],
  );
  // items 已由 App 统一过滤+排序（含搜索匹配），这里直接用，避免二次 itemMatches。
  const visible = items;

  // 对齐手机端：切换分类/标签后列表回到顶部，不停在上次滚动位置
  const scrollRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    scrollRef.current?.scrollTo({ top: 0 });
  }, [sectionTitle]);

  return (
    <div className="item-list">
      <div className="item-list-top">
        <div className="list-head">
          <div className="list-title" title={sectionTitle}>
            {sectionTitle}
          </div>
          <div className="list-ctls">
            <SelectMenu
              value={sortMode}
              title="排序方式"
              options={(Object.keys(SORT_LABELS) as SortMode[]).map((m) => ({
                value: m,
                label: `按${SORT_LABELS[m]}`,
              }))}
              onChange={(v) => onChangeSort(v as SortMode)}
              triggerClassName="list-ctl list-ctl-sel"
            />
            <button className="btn list-ctl" title="切换升 / 降序" onClick={() => onChangeSort(sortMode)}>
              <Icon name={sortAsc ? "arrow-up" : "arrow-down"} size={16} className="bold-ico" />
            </button>
            <button className="btn primary list-ctl" onClick={onNew}>
              <Icon name="plus" size={16} />
              新建
            </button>
          </div>
        </div>
        <div className="input-wrap">
          <span className="ico">
            <Icon name="search" size={16} />
          </span>
          <input
            ref={searchRef}
            className={`input with-ico${query ? " with-clear" : ""}`}
            placeholder={searchPasswords ? "搜索密码、账号、网址" : "搜索标题、账号、网址"}
            value={query}
            onChange={(e) => onQuery(e.target.value)}
            onKeyDown={(e) => {
              // 有搜索词时按 Esc 清空并保留焦点；无词时不拦截，交给其它 Esc 处理
              if (e.key !== "Escape" || !query) return;
              e.preventDefault();
              e.stopPropagation();
              onQuery("");
            }}
          />
          {query && (
            <button
              className="icon-btn in-frame"
              title="清除搜索"
              aria-label="清除搜索"
              onClick={() => {
                onQuery("");
                searchRef.current?.focus();
              }}
            >
              <Icon name="close" size={14} />
            </button>
          )}
        </div>
        {syncText && <div className="list-sync">{syncText}</div>}
      </div>

      <div className="item-scroll" ref={scrollRef}>
        {visible.length === 0 && (
          <div className="empty-state">
            <div className="empty-state-icon">
              <Icon name={items.length === 0 ? "folder" : "search"} size={30} />
            </div>
            <div className="empty-state-title">
              {items.length === 0 ? "这里还没有条目" : "没有匹配的条目"}
            </div>
            <div className="empty-state-sub">
              {items.length === 0 ? "点击右上角“＋ 新建”添加你的第一条密码" : "换个关键词或清除筛选后再试试"}
            </div>
          </div>
        )}
        {visible.map((item) => {
          const icon = itemIcon(item);
          const labels = item.labelIds
            .map((id) => labelById.get(id))
            .filter((l): l is Label => Boolean(l));
          return (
            <div
              key={item.id}
              role="button"
              tabIndex={0}
              className={`item-card${selectedId === item.id ? " selected" : ""}`}
              onClick={() => onSelect(item.id)}
              onKeyDown={(e) => {
                // 焦点在内层按钮（收藏）时不接管：避免 Enter 同时触发收藏与选中
                if (e.target !== e.currentTarget) return;
                if (e.key === "Enter" || e.key === " ") onSelect(item.id);
              }}
            >
              <span
                className={`item-icon${icon.kind === "emoji" ? " emoji" : ""}${icon.kind === "img" ? " has-img" : ""}`}
                style={iconBg(icon)}
              >
                {icon.kind === "img" ? (
                  <img src={icon.src} alt="" />
                ) : icon.kind === "char" ? (
                  icon.char
                ) : (
                  icon.emoji
                )}
              </span>
              <span className="grow" style={{ minWidth: 0 }}>
                <span className="item-title-row">
                  <span className="item-title">{item.title || "未命名"}</span>
                </span>
                {labels.length > 0 && (
                  <div className="item-meta">
                    {labels.map((l) => (
                      <span key={l.id} className="chip-dot">
                        <span className="dot" style={{ background: labelColorCss(l.color) }} />
                        {l.name}
                      </span>
                    ))}
                  </div>
                )}
              </span>
              <button
                className="icon-btn item-fav"
                title={item.favorite ? "取消收藏" : "收藏"}
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleFavorite(item);
                }}
              >
                <Icon
                  name={item.favorite ? "star-filled" : "star"}
                  size={16}
                  className={item.favorite ? "star-on" : ""}
                />
              </button>
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** 列表在同步提示、Toast 等无关状态变化时不必重渲染 */
export const ItemList = memo(ItemListInner);
