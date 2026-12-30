// SPDX-License-Identifier: MIT
import { useState } from "react";
import {
  Area,
  AreaChart,
  Bar,
  BarChart,
  Brush,
  CartesianGrid,
  Cell,
  Legend,
  Line,
  LineChart,
  Pie,
  PieChart,
  ReferenceLine,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";

const data = Array.from({ length: 12 }, (_, index) => ({
  month: ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][index],
  sales: 200 + ((index * 137) % 400),
  cost: 100 + ((index * 89) % 250),
}));
const parts = [
  { name: "Rent", value: 40, color: "#2563eb" },
  { name: "Food", value: 25, color: "#16a34a" },
  { name: "Travel", value: 20, color: "#f97316" },
  { name: "Other", value: 15, color: "#a855f7" },
];

export function App() {
  const [wide, setWide] = useState(false);
  const [picked, setPicked] = useState("none");
  const [shown, setShown] = useState(true);
  return (
    <main>
      <div className="tools">
        <button data-testid="wide" onClick={() => setWide(!wide)}>Width</button>
        <output data-testid="picked">{picked}</output>
      </div>
      <div className="cell" style={{ width: wide ? 470 : 380 }} data-testid="line">
        <ResponsiveContainer width="100%" height={250}>
          <LineChart data={data} margin={{ top: 10, right: 20, left: 0, bottom: 0 }}>
            <CartesianGrid strokeDasharray="3 3" />
            <XAxis dataKey="month" />
            <YAxis />
            <Tooltip isAnimationActive={false} />
            <Legend onClick={() => setShown(!shown)} />
            <ReferenceLine y={400} stroke="red" label="Goal" />
            <Line type="monotone" dataKey="sales" stroke="#2563eb" isAnimationActive={false} hide={!shown} />
            <Line type="step" dataKey="cost" stroke="#f97316" isAnimationActive={false} strokeDasharray="5 2" />
            <Brush dataKey="month" height={24} stroke="#2563eb" />
          </LineChart>
        </ResponsiveContainer>
      </div>
      <div className="cell pie" data-testid="pie">
        <PieChart width={280} height={250}>
          <Pie
            data={parts}
            dataKey="value"
            nameKey="name"
            innerRadius={40}
            outerRadius={80}
            paddingAngle={2}
            label
            isAnimationActive={false}
            onClick={(part) => setPicked(String(part.name))}
          >
            {parts.map((part) => <Cell key={part.name} fill={part.color} />)}
          </Pie>
          <Tooltip isAnimationActive={false} />
        </PieChart>
      </div>
      <div className="cell" data-testid="bar">
        <BarChart width={380} height={250} data={data}>
          <XAxis dataKey="month" angle={-45} textAnchor="end" height={50} interval={0} />
          <YAxis yAxisId="left" />
          <YAxis yAxisId="right" orientation="right" unit="k" />
          <Tooltip isAnimationActive={false} cursor={{ fill: "#e2e8f0" }} />
          <Bar yAxisId="left" dataKey="sales" stackId="a" fill="#2563eb" isAnimationActive={false} />
          <Bar yAxisId="left" dataKey="cost" stackId="a" fill="#93c5fd" radius={[4, 4, 0, 0]} isAnimationActive={false} />
        </BarChart>
      </div>
      <div className="cell" data-testid="area">
        <AreaChart width={280} height={250} data={data}>
          <defs>
            <linearGradient id="fade" x1="0" y1="0" x2="0" y2="1">
              <stop offset="5%" stopColor="#16a34a" stopOpacity={0.8} />
              <stop offset="95%" stopColor="#16a34a" stopOpacity={0} />
            </linearGradient>
          </defs>
          <XAxis dataKey="month" />
          <Tooltip isAnimationActive={false} />
          <Area type="natural" dataKey="sales" stroke="#16a34a" fill="url(#fade)" isAnimationActive={false} />
        </AreaChart>
      </div>
    </main>
  );
}
