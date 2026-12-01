import { useCallback, useEffect, useRef, useState } from "react";
import { api, cover } from "../api";
import type { SrcDetail, SrcEpisode } from "../types";
import VideoSurface, { type VideoHandle } from "../components/VideoSurface";
import { Empty, Img } from "../components/ui";
import { IBack, IPlayF } from "../icons";

/** 多源通用观看页：详情 + 选集 + 播放（播放地址经 Rust 媒体代理带源专属请求头）。 */
export default function SrcWatch({ source, sourceName, sourceId, title, onBack }: {
  source: string; sourceName: string; sourceId: string; title: string; onBack: () => void;
}) {
  const [detail, setDetail] = useState<SrcDetail | null>(null);
  const [error, setError] = useState("");
  const [cur, setCur] = useState<SrcEpisode | null>(null);
  const [playUrl, setPlayUrl] = useState("");
  const [playErr, setPlayErr] = useState("");
  const [playLoading, setPlayLoading] = useState(false);
  const vref = useRef<VideoHandle>(null);
  const seqRef = useRef(0);

  const playEp = useCallback(async (ep: SrcEpisode) => {
    const seq = ++seqRef.current;
    setCur(ep);
    setPlayErr("");
    setPlayLoading(true);
    try {
      const m = await api.srcPlay(source, sourceId, ep.key);
      if (seq !== seqRef.current) return;
      if (!m.play_url) throw new Error("未取得播放地址");
      setPlayUrl(m.play_url);
    } catch (e) {
      if (seq !== seqRef.current) return;
      setPlayUrl("");
      setPlayErr((e as Error).message);
    } finally {
      if (seq === seqRef.current) setPlayLoading(false);
    }
  }, [source, sourceId]);

  useEffect(() => {
    let alive = true;
    setDetail(null); setError(""); setPlayUrl(""); setCur(null);
    api.srcDetail(source, sourceId)
      .then((d) => {
        if (!alive) return;
        setDetail(d);
        if (d.episodes.length) playEp(d.episodes[0]);
      })
      .catch((e) => { if (alive) setError((e as Error).message); });
    return () => { alive = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [source, sourceId]);

  const onEnded = useCallback(() => {
    if (!detail || !cur) return;
    const idx = detail.episodes.findIndex((e) => e.key === cur.key);
    const next = detail.episodes[idx + 1];
    if (next) playEp(next);
  }, [detail, cur, playEp]);

  const card = detail?.card;

  return (
    <div className="absolute inset-0 bg-bg flex flex-col">
      {/* 顶栏 */}
      <div className="shrink-0 flex items-center gap-2 px-2 h-[52px]" style={{ paddingTop: "var(--sat, 0px)" }}>
        <button onClick={onBack} className="w-10 h-10 flex items-center justify-center pressable text-on">
          <IBack size={20} />
        </button>
        <div className="flex-1 min-w-0">
          <div className="text-[15px] font-semibold text-on truncate">{card?.title || title}</div>
          <div className="text-[10.5px] text-mut">{sourceName}{cur ? ` · 第 ${cur.ep} 集` : ""}</div>
        </div>
      </div>

      {/* 播放器 */}
      <div className="shrink-0 w-full bg-black relative" style={{ aspectRatio: "16/9" }}>
        {playUrl ? (
          <VideoSurface ref={vref} src={playUrl} poster={card ? cover(card.cover) : undefined}
            autoPlay onEnded={onEnded} onClick={() => vref.current?.toggle()}
            onError={(msg) => setPlayErr(`播放失败（${msg}），点下方集数可重试`)}
            className="absolute inset-0 w-full h-full" />
        ) : (
          <div className="absolute inset-0 flex flex-col items-center justify-center gap-2 px-6 text-center">
            {playLoading || !playErr ? (
              <div className="w-8 h-8 spinner" />
            ) : (
              <>
                <IPlayF size={30} className="text-white/40" />
                <div className="text-[12.5px] text-white/70 leading-relaxed">{playErr}</div>
              </>
            )}
          </div>
        )}
        {playUrl && playErr && (
          <div className="absolute bottom-2 inset-x-3 text-center text-[11px] text-white/85 bg-black/55 rounded px-2 py-1">
            {playErr}
          </div>
        )}
      </div>

      {/* 详情与选集 */}
      <div className="flex-1 scroll-y pb-10">
        {!detail && !error && <div className="flex justify-center py-10"><div className="w-8 h-8 spinner" /></div>}
        {error && (
          <Empty icon={<IBack size={26} className="text-mut" />} title="详情加载失败" sub={error}
            action="返回" onAction={onBack} />
        )}
        {detail && card && (
          <div className="px-4 pt-4 a-rise">
            <div className="flex gap-3">
              <div className="relative w-[86px] shrink-0 rounded-(--r-sm) overflow-hidden bg-s2" style={{ aspectRatio: "3/4" }}>
                <Img src={card.cover} alt={card.title} />
              </div>
              <div className="flex-1 min-w-0">
                <div className="text-[16px] font-bold text-on leading-snug">{card.title}</div>
                <div className="text-[11.5px] text-mut mt-1.5 leading-relaxed">
                  {[card.category_name,
                    card.episodes > 0 ? (card.status === "finished" ? `全 ${card.episodes} 集` : `更新至 ${card.episodes} 集`) : "",
                    card.score ? `评分 ${card.score}` : "",
                    card.views || "",
                  ].filter(Boolean).join(" · ")}
                </div>
                {card.tags.length > 0 && (
                  <div className="flex flex-wrap gap-1.5 mt-2">
                    {card.tags.slice(0, 6).map((t) => (
                      <span key={t} className="px-2 h-[22px] leading-[22px] rounded-full bg-s2 text-[10.5px] text-on/75">{t}</span>
                    ))}
                  </div>
                )}
              </div>
            </div>
            {detail.desc && (
              <p className="text-[12.5px] text-on/75 leading-relaxed mt-3">{detail.desc}</p>
            )}

            <div className="text-[14px] font-semibold text-on mt-5 mb-2.5">选集</div>
            {detail.episodes.length === 0 && <div className="text-[12px] text-mut">暂无可播放分集</div>}
            <div className="grid gap-2" style={{ gridTemplateColumns: "repeat(auto-fill, minmax(52px, 1fr))" }}>
              {detail.episodes.map((ep) => (
                <button key={ep.key} onClick={() => playEp(ep)}
                  className={`h-10 rounded-(--r-sm) text-[13px] pressable relative ${
                    cur?.key === ep.key ? "bg-primary text-on-primary font-bold" : "bg-s2 text-on/85"}`}>
                  {ep.ep}
                  {ep.vip && <span className="absolute top-0.5 right-1 text-[8.5px] text-amber-400 font-bold">VIP</span>}
                </button>
              ))}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
