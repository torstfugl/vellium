// SPDX-License-Identifier: MIT
import { useState } from "react";
import { type DateRange, DayPicker } from "react-day-picker";
import "react-day-picker/style.css";

const today = new Date(2026, 1, 11);
const show = (day?: Date) => (day ? `${day.getFullYear()}-${day.getMonth() + 1}-${day.getDate()}` : "none");

export function App() {
  const [range, setRange] = useState<DateRange | undefined>({ from: new Date(2026, 1, 5), to: new Date(2026, 1, 9) });
  const [day, setDay] = useState<Date | undefined>();
  return (
    <main>
      <div data-testid="range">
        <DayPicker
          mode="range"
          numberOfMonths={2}
          defaultMonth={today}
          today={today}
          selected={range}
          onSelect={setRange}
          disabled={{ dayOfWeek: [0] }}
          showOutsideDays
        />
      </div>
      <output data-testid="chosen">{show(range?.from)} to {show(range?.to)}</output>
      <div data-testid="single">
        <DayPicker
          mode="single"
          captionLayout="dropdown"
          startMonth={new Date(2024, 0)}
          endMonth={new Date(2028, 11)}
          defaultMonth={today}
          today={today}
          selected={day}
          onSelect={setDay}
          footer={`Chosen: ${show(day)}`}
        />
      </div>
    </main>
  );
}
