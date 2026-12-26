declare module "lottie-web/build/player/lottie_light" {
  interface AnimationItem {
    destroy: () => void;
    addEventListener: (name: string, cb: () => void) => void;
  }
  interface LottiePlayer {
    loadAnimation: (params: {
      container: Element;
      renderer: "svg" | "canvas" | "html";
      loop?: boolean;
      autoplay?: boolean;
      animationData: Record<string, unknown>;
    }) => AnimationItem;
  }
  const lottie: LottiePlayer;
  export default lottie;
}
