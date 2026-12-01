import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api";
import type { SrcCard, SrcCategory } from "../types";
import { useStore } from "../store";
import { Empty, Img } from "../components/ui";
import { ISearch } from "../icons";

/** 多源通用目录页：分类 chips + 搜索 + 宫格分页。黄果之外的源共用。 */
export default function SrcBrowse({ source, name }: { source: string; name: string }) {
  const { push, toast } = useStore();
  const [cats, setCats] = useState<SrcCategory[]>([]);
  const [cate, setCate] = useState("");
  const [items, setItems] = useState<SrcCard[]>([]);
  const [page, setPage] = useState(1);
  const [hasMore, setHasMore] = useState(false);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState("");
  const [input, setInput] = useState("");
  const [query, setQuery] = useState("");
  const seqRef = useRef(0);

  const load = useCallback(async (pg: number, ct: string, q: string, append: boolean) => {
    const seq = ++seqRef.current;
    if (append) setLoadingMore(true); else setLoading(true);
    try {
      const res = q
        ? await api.srcSearch(source, pg, q)
        : await api.srcCatalog(source, pg, ct);
      if (seq !== seqRef.current) return;
      setItems((prev) => (append ? [...prev, ...res.items] : res.items));
      setHasMore(res.has_more);
      setPage(pg);
      setError("");
    } catch (e) {
      if (seq !== seqRef.current) return;
      if (!append) { setItems([]); setHasMore(false); setError((e as Error).message); }
      else toast((e as Error).message, "info");
    } finally {
      if (seq === seqRef.current) { setLoading(false); setLoadingMore(false); }
    }
  }, [source, toast]);

  useEffect(() => {
    let alive = true;
    setCate(""); setQuery(""); setInput(""); setItems([]);
    api.srcCategories(source)
      .then((cs) => { if (alive) setCats(cs); })
      .catch(() => { if (alive) setCats([]); });
    load(1, "", "", false);
    return () => { alive = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [source]);

  const pickCate = (id: string) => {
    setCate(id); setQuery(""); setInput("");
    load(1, id, "", false);
  };
  const doSearch = () => {
    const q = input.trim();
    setQuery(q);
    load(1, cate, q, false);
  };

  return (
    <div className="absolute inset-0 bg-bg flex flex-col">
      <div className="shrink-0 px-4 pb-1" style={{ paddingTop: "calc(var(--sat, 0px) + 14px)" }}>
        <div className="flex items-end gap-2.5">
          <span className="text-[24px] font-bold text-on leading-none">{name}</span>
          <span className="text-[11px] text-mut pb-0.5">外部站点 · 游客模式</span>
        </div>
        {/* 源内搜索 */}
        <div className="mt-3 flex items-center gap-2">
          <div className="flex-1 flex items-center gap-2 h-10 px-3 rounded-(--r-ctl) bg-s2">
            <ISearch size={16} className="text-mut shrink-0" />
            <input
              value={input}
              onChange={(e) => setInput(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter") doSearch(); }}
              placeholder={`在${name}里搜索`}
              className="flex-1 bg-transparent outline-none text-[13.5px] text-on placeholder:text-mut min-w-0"
            />
            {input && (
              <button onClick={() => { setInput(""); setQuery(""); load(1, cate, "", false); }}
                className="text-mut text-[12px] shrink-0 pressable">清除</button>
            )}
          </div>
          <button onClick={doSearch}
            className="h-10 px-4 rounded-(--r-ctl) bg-primary text-on-primary text-[13px] font-bold pressable shrink-0">
            搜索
          </button>
        </div>
        {/* 分类 chips（搜索态隐藏） */}
        {!query && cats.length > 0 && (
          <div className="mt-3 flex gap-2 overflow-x-auto pb-2 -mx-4 px-4" style={{ scrollbarWidth: "none" }}>
            {[{ id: "", name: "热门" }, ...cats].map((c) => (
              <button key={c.id || "__hot"} onClick={() => pickCate(c.id)}
                className={`shrink-0 h-8 px-3.5 rounded-full text-[12.5px] pressable ${
                  cate === c.id ? "bg-primary text-on-primary font-bold" : "bg-s2 text-on/80"}`}>
                {c.name}
              </button>
            ))}
          </div>
        )}
        {query && <div className="mt-2 text-[12px] text-mut">“{query}” 的搜索结果</div>}
      </div>

      <div className="flex-1 scroll-y pb-24 pt-2 px-4">
        {loading && <div className="flex justify-center py-10"><div className="w-8 h-8 spinner" /></div>}
        {!loading && error && (
          <Empty icon={<ISearch size={26} className="text-mut" />} title="这个源暂时连不上" sub={error}
            action="重试" onAction={() => load(1, cate, query, false)} />
        )}
        {!loading && !error && items.length === 0 && (
          <Empty icon={<ISearch size={26} className="text-mut" />} title="没有内容" sub="换个分类或关键词试试" />
        )}
        {!loading && items.length > 0 && (
          <>
            <div className="grid gap-2.5" style={{ gridTemplateColumns: "repeat(auto-fill, minmax(108px, 1fr))" }}>
              {items.map((v) => (
                <button key={v.source_id} className="text-left pressable"
                  onClick={() => push({ kind: "srcwatch", source, sourceId: v.source_id, title: v.title })}>
                  <div className="relative w-full rounded-(--r-sm) overflow-hidden bg-s2" style={{ aspectRatio: "3/4" }}>
                    <Img src={v.cover} alt={v.title} />
                    {v.episodes > 0 && (
                      <span className="absolute bottom-1 right-1 px-1.5 h-[18px] leading-[18px] rounded text-[10px] text-white bg-black/55">
                        {v.status === "finished" ? `全${v.episodes}集` : `${v.episodes}集`}
                      </span>
                    )}
                    {v.score && (
                      <span className="absolute top-1 left-1 px-1.5 h-[18px] leading-[18px] rounded text-[10px] text-white bg-black/55">
                        {v.score}
                      </span>
                    )}
                  </div>
                  <div className="mt-1.5 text-[12.5px] text-on leading-tight line-clamp-2">{v.title}</div>
                  <div className="text-[10.5px] text-mut mt-0.5">{v.category_name}</div>
                </button>
              ))}
            </div>
            {hasMore && (
              <button onClick={() => load(page + 1, cate, query, true)} disabled={loadingMore}
                className="mt-5 w-full h-11 rounded-(--r-ctl) bg-s2 text-[13px] text-on pressable disabled:opacity-50">
                {loadingMore ? "加载中…" : "加载更多"}
              </button>
            )}
          </>
        )}
      </div>
    </div>
  );
}
