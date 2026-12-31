// SPDX-License-Identifier: MIT
import { useCallback, useEffect, useState } from "react";
import useEmblaCarousel from "embla-carousel-react";
import { Keyboard, Mousewheel, Navigation, Pagination, Scrollbar } from "swiper/modules";
import { Swiper, SwiperSlide } from "swiper/react";
import "swiper/css";
import "swiper/css/navigation";
import "swiper/css/pagination";
import "swiper/css/scrollbar";

const slides = [1, 2, 3, 4, 5, 6];

function Embla() {
  const [ref, api] = useEmblaCarousel({ align: "start", duration: 15 });
  const [at, setAt] = useState(0);
  const [ends, setEnds] = useState([false, false]);
  const show = useCallback(() => {
    if (!api) return;
    setAt(api.selectedScrollSnap());
    setEnds([api.canScrollPrev(), api.canScrollNext()]);
  }, [api]);
  useEffect(() => {
    if (!api) return;
    show();
    api.on("select", show).on("reInit", show);
  }, [api, show]);
  return (
    <div>
      <div className="embla" ref={ref} data-testid="embla">
        <div>{slides.map((name) => <div className="slide" key={name}><div>{name}</div></div>)}</div>
      </div>
      <div className="dots">
        <button data-testid="prev" disabled={!ends[0]} onClick={() => api?.scrollPrev()}>Back</button>
        <button data-testid="next" disabled={!ends[1]} onClick={() => api?.scrollNext()}>Next</button>
        {api?.scrollSnapList().map((_, index) => <i key={index} className={index === at ? "on" : ""} />)}
      </div>
    </div>
  );
}

function Tall() {
  const [ref] = useEmblaCarousel({ axis: "y", loop: true, dragFree: false, duration: 15 });
  return (
    <div className="embla tall" ref={ref} data-testid="tall">
      <div>{slides.map((name) => <div className="slide" key={name}><div>Row {name}</div></div>)}</div>
    </div>
  );
}

export function App() {
  return (
    <main>
      <Embla />
      <Swiper
        data-testid="swiper"
        modules={[Navigation, Pagination, Scrollbar, Keyboard, Mousewheel]}
        slidesPerView={2.5}
        spaceBetween={12}
        speed={150}
        navigation
        keyboard
        shortSwipes={false}
        longSwipesMs={0}
        mousewheel={{ forceToAxis: true }}
        pagination={{ clickable: true }}
        scrollbar={{ draggable: true }}
      >
        {slides.map((name) => <SwiperSlide key={name}>{name}</SwiperSlide>)}
      </Swiper>
      <div className="pair">
        <Tall />
        <Swiper data-testid="fade" modules={[Pagination]} loop shortSwipes={false} longSwipesMs={0} speed={150} pagination={{ type: "fraction" }}>
          {slides.map((name) => <SwiperSlide key={name}>{name}</SwiperSlide>)}
        </Swiper>
      </div>
    </main>
  );
}
