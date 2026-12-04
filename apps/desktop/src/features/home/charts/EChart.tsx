import { BarChart } from "echarts/charts";
import { GridComponent, MarkLineComponent, TooltipComponent } from "echarts/components";
import { getInstanceByDom, init, use, type EChartsCoreOption } from "echarts/core";
import { CanvasRenderer } from "echarts/renderers";
import { useEffect, useLayoutEffect, useRef, type MouseEventHandler } from "react";
import styles from "./EChart.module.scss";

const useIsomorphicLayoutEffect = typeof window !== "undefined" ? useLayoutEffect : useEffect;

use([BarChart, GridComponent, MarkLineComponent, TooltipComponent, CanvasRenderer]);

type EChartProps = {
  option: EChartsCoreOption;
  className?: string;
  onMouseEnter?: MouseEventHandler<HTMLDivElement>;
  onMouseLeave?: MouseEventHandler<HTMLDivElement>;
  /** 图表内的点击，参数是 ECharts 的事件对象（含 dataIndex）。 */
  onClick?: (params: unknown) => void;
};

function dismissChartHover(node: HTMLDivElement | null) {
  if (!node) return;
  const instance = getInstanceByDom(node);
  if (!instance) return;
  instance.dispatchAction({ type: "hideTip" });
  instance.dispatchAction({ type: "updateAxisPointer", currTrigger: "leave" });
  instance.dispatchAction({ type: "downplay" });
}

export function EChart({ option, className = styles.root, onMouseEnter, onMouseLeave, onClick }: EChartProps) {
  const element = useRef<HTMLDivElement>(null);
  const optionRef = useRef<EChartsCoreOption | null>(null);
  const hasRenderedRef = useRef(false);
  const clickHandler = useRef(onClick);
  clickHandler.current = onClick;

  // 图表实例与 canvas 只在看得见的时候存在：路由是 keep-alive 的，离开首页后组件留在
  // DOM 里（display:none），ECharts 的画布却会一直占着（GPU 进程里这一坨最值钱）。
  // 视口观察器在被藏起来的那一刻给出 isIntersecting=false，据此销毁实例，回到页面再建。
  useEffect(() => {
    const node = element.current;
    if (!node) return;
    let chart: ReturnType<typeof init> | null = null;
    let resize: ResizeObserver | null = null;
    const handler = (params: unknown) => clickHandler.current?.(params);
    const onWindowBlur = () => dismissChartHover(node);
    const show = () => {
      if (chart) return;
      chart = init(node, undefined, { renderer: "canvas" });
      chart.on("click", handler);
      window.addEventListener("blur", onWindowBlur);
      if (optionRef.current) {
        chart.setOption(optionRef.current, { notMerge: true });
        hasRenderedRef.current = true;
      }
      resize = new ResizeObserver(() => chart?.resize());
      resize.observe(node);
    };
    const hide = () => {
      window.removeEventListener("blur", onWindowBlur);
      resize?.disconnect();
      resize = null;
      chart?.off("click", handler);
      chart?.dispose();
      chart = null;
      hasRenderedRef.current = false;
    };
    const visibility = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) show();
      else hide();
    });
    visibility.observe(node);
    return () => {
      visibility.disconnect();
      hide();
    };
  }, []);

  useIsomorphicLayoutEffect(() => {
    optionRef.current = option;
    const node = element.current;
    const instance = node ? getInstanceByDom(node) : undefined;
    if (!instance) return;
    instance.setOption(option, { notMerge: !hasRenderedRef.current, lazyUpdate: false });
    hasRenderedRef.current = true;
  }, [option]);

  return <div
    ref={element}
    className={className}
    onMouseEnter={onMouseEnter}
    onMouseLeave={(event) => {
      dismissChartHover(element.current);
      onMouseLeave?.(event);
    }}
    onPointerLeave={() => dismissChartHover(element.current)}
  />;
}
