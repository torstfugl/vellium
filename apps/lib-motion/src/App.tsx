// SPDX-License-Identifier: MIT
import { useRef, useState } from "react";
import { AnimatePresence, LayoutGroup, Reorder, motion, useMotionValueEvent, useScroll, useTransform } from "motion/react";

const tabs = ["Inbox", "Drafts", "Sent mail"];

function Tabs() {
  const [tab, setTab] = useState(tabs[0]!);
  return (
    <LayoutGroup>
      <div className="tabs">
        {tabs.map((name) => (
          <button key={name} data-testid={name} onClick={() => setTab(name)}>
            {name}
            {tab === name && <motion.i layoutId="line" className="line" data-testid="line" transition={{ duration: 0.2 }} />}
          </button>
        ))}
      </div>
      <AnimatePresence mode="wait" initial={false}>
        <motion.p
          key={tab}
          data-testid="panel"
          initial={{ opacity: 0, x: 20 }}
          animate={{ opacity: 1, x: 0 }}
          exit={{ opacity: 0, x: -20 }}
          transition={{ duration: 0.1 }}
        >
          Messages in {tab}
        </motion.p>
      </AnimatePresence>
    </LayoutGroup>
  );
}

function Box() {
  const [open, setOpen] = useState(false);
  return (
    <motion.div
      layout
      className="box"
      data-testid="box"
      data-open={open}
      onClick={() => setOpen(!open)}
      whileHover={{ backgroundColor: "#bfdbfe" }}
      whileTap={{ scale: 0.95 }}
      style={{ borderRadius: 12, width: open ? 220 : 120, height: open ? 90 : 60 }}
      transition={{ type: "spring", stiffness: 600, damping: 40 }}
    >
      <motion.b layout="position">Box</motion.b>
      <AnimatePresence>
        {open && (
          <motion.small key="more" initial={{ height: 0 }} animate={{ height: "auto" }} exit={{ height: 0 }} data-testid="more">
            Some more lines of text here
          </motion.small>
        )}
      </AnimatePresence>
    </motion.div>
  );
}

function Order() {
  const [items, setItems] = useState(["One", "Two", "Three", "Four"]);
  return (
    <Reorder.Group axis="y" values={items} onReorder={setItems} className="order" data-testid="order">
      {items.map((item) => (
        <Reorder.Item key={item} value={item} className="entry" data-testid={item} whileDrag={{ scale: 1.05 }}>
          {item}
        </Reorder.Item>
      ))}
    </Reorder.Group>
  );
}

function Reader() {
  const container = useRef<HTMLDivElement>(null);
  const { scrollYProgress } = useScroll({ container });
  const color = useTransform(scrollYProgress, [0, 1], ["#ef4444", "#22c55e"]);
  const [progress, setProgress] = useState(0);
  useMotionValueEvent(scrollYProgress, "change", (value) => setProgress(Math.round(value * 100)));
  return (
    <div className="reader">
      <motion.div className="progress" data-testid="progress" style={{ scaleX: scrollYProgress, backgroundColor: color }} />
      <output data-testid="percent">{progress}%</output>
      <div className="pages" ref={container} data-testid="pages">
        {[1, 2, 3].map((page) => (
          <motion.div
            key={page}
            className="page"
            initial={{ opacity: 0 }}
            whileInView={{ opacity: 1 }}
            viewport={{ root: container, amount: 0.5, once: true }}
          >
            Page {page}
          </motion.div>
        ))}
      </div>
    </div>
  );
}

const list = { shown: { transition: { staggerChildren: 0.05 } }, hidden: {} };
const dot = { shown: { opacity: 1, scale: 1, rotate: 45 }, hidden: { opacity: 0, scale: 0, rotate: 0 } };

export function App() {
  const bounds = useRef<HTMLDivElement>(null);
  const [dots, setDots] = useState(false);
  return (
    <main>
      <Tabs />
      <Box />
      <Order />
      <Reader />
      <div className="bounds" ref={bounds} data-testid="bounds">
        <motion.div drag dragConstraints={bounds} dragElastic={0} dragMomentum={false} className="puck" data-testid="puck" />
      </div>
      <button className="show" data-testid="show" onClick={() => setDots(!dots)}>Dots</button>
      <motion.div className="dots" variants={list} initial="hidden" animate={dots ? "shown" : "hidden"} data-testid="dots">
        {[1, 2, 3, 4].map((key) => <motion.span key={key} className="dot" variants={dot} />)}
      </motion.div>
      <svg className="path" viewBox="0 0 100 50" width="200" height="100">
        <motion.path
          d="M5 45 C 30 5, 70 5, 95 45"
          fill="none"
          stroke="#2563eb"
          strokeWidth="4"
          initial={false}
          animate={{ pathLength: dots ? 1 : 0.4 }}
          data-testid="path"
        />
      </svg>
    </main>
  );
}
