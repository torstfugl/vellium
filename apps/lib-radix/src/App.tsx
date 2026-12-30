// SPDX-License-Identifier: MIT
import { useState } from "react";
import {
  Accordion,
  Checkbox,
  ContextMenu,
  HoverCard,
  Menubar,
  RadioGroup,
  ScrollArea,
  Select,
  Slider,
  Switch,
  Toast,
  ToggleGroup,
  Tooltip,
} from "radix-ui";

const fruits = ["Apple", "Banana", "Blueberry", "Cherry", "Grape", "Kiwi", "Lemon", "Mango", "Orange", "Peach", "Pear", "Plum", "Quince", "Raspberry"];

function FruitSelect() {
  return (
    <Select.Root name="fruit" defaultValue="Cherry">
      <Select.Trigger className="trigger" data-testid="select" aria-label="Fruit">
        <Select.Value />
        <Select.Icon>v</Select.Icon>
      </Select.Trigger>
      <Select.Portal>
        <Select.Content className="menu">
          <Select.ScrollUpButton className="arrow">up</Select.ScrollUpButton>
          <Select.Viewport>
            {fruits.map((fruit) => (
              <Select.Item key={fruit} value={fruit} className="item" disabled={fruit === "Grape"}>
                <Select.ItemText>{fruit}</Select.ItemText>
              </Select.Item>
            ))}
          </Select.Viewport>
          <Select.ScrollDownButton className="arrow">down</Select.ScrollDownButton>
        </Select.Content>
      </Select.Portal>
    </Select.Root>
  );
}

function Menus() {
  const [wrap, setWrap] = useState(false);
  const [size, setSize] = useState("m");
  return (
    <Menubar.Root className="menubar">
      <Menubar.Menu>
        <Menubar.Trigger className="plain" data-testid="file">File</Menubar.Trigger>
        <Menubar.Portal>
          <Menubar.Content className="menu" align="start" sideOffset={4}>
            <Menubar.Item className="item">New</Menubar.Item>
            <Menubar.Item className="item" disabled>Open</Menubar.Item>
            <Menubar.Sub>
              <Menubar.SubTrigger className="item">Share</Menubar.SubTrigger>
              <Menubar.Portal>
                <Menubar.SubContent className="menu" sideOffset={2}>
                  <Menubar.Item className="item">Email</Menubar.Item>
                  <Menubar.Item className="item">Message</Menubar.Item>
                </Menubar.SubContent>
              </Menubar.Portal>
            </Menubar.Sub>
            <Menubar.Separator className="separator" />
            <Menubar.Item className="item">Print</Menubar.Item>
          </Menubar.Content>
        </Menubar.Portal>
      </Menubar.Menu>
      <Menubar.Menu>
        <Menubar.Trigger className="plain" data-testid="view">View</Menubar.Trigger>
        <Menubar.Portal>
          <Menubar.Content className="menu" align="start" sideOffset={4}>
            <Menubar.CheckboxItem className="item" checked={wrap} onCheckedChange={setWrap}>
              Wrap <Menubar.ItemIndicator>on</Menubar.ItemIndicator>
            </Menubar.CheckboxItem>
            <Menubar.RadioGroup value={size} onValueChange={setSize}>
              {["s", "m", "l"].map((value) => (
                <Menubar.RadioItem key={value} value={value} className="item">
                  Size {value} <Menubar.ItemIndicator>on</Menubar.ItemIndicator>
                </Menubar.RadioItem>
              ))}
            </Menubar.RadioGroup>
          </Menubar.Content>
        </Menubar.Portal>
      </Menubar.Menu>
    </Menubar.Root>
  );
}

export function App() {
  const [range, setRange] = useState([20, 60]);
  const [toast, setToast] = useState(false);
  return (
    <Tooltip.Provider delayDuration={0} skipDelayDuration={0}>
      <Toast.Provider swipeDirection="right" duration={600000}>
        <Menus />
        <form className="columns" onSubmit={(event) => event.preventDefault()}>
          <section>
            <FruitSelect />
            <Slider.Root
              className="slider"
              data-testid="slider"
              name="range"
              value={range}
              onValueChange={setRange}
              step={5}
              minStepsBetweenThumbs={1}
            >
              <Slider.Track className="track">
                <Slider.Range className="range" />
              </Slider.Track>
              <Slider.Thumb className="thumb" aria-label="From" />
              <Slider.Thumb className="thumb" aria-label="To" />
            </Slider.Root>
            <output data-testid="range">{range.join(" to ")}</output>
            <label className="row">
              <Checkbox.Root className="box" name="terms" defaultChecked="indeterminate" data-testid="checkbox">
                <Checkbox.Indicator className="mark" />
              </Checkbox.Root>
              Accept terms
            </label>
            <label className="row">
              <Switch.Root className="switch" name="power" data-testid="switch">
                <Switch.Thumb className="knob" />
              </Switch.Root>
              Power
            </label>
            <RadioGroup.Root className="row" name="speed" defaultValue="slow" data-testid="radios">
              {["slow", "medium", "fast"].map((value) => (
                <label key={value} className="row">
                  <RadioGroup.Item className="box round" value={value} data-testid={value}>
                    <RadioGroup.Indicator className="mark round" />
                  </RadioGroup.Item>
                  {value}
                </label>
              ))}
            </RadioGroup.Root>
            <ToggleGroup.Root type="multiple" className="row" aria-label="Style">
              {["Bold", "Italic", "Underline"].map((name) => (
                <ToggleGroup.Item key={name} value={name} className="plain" data-testid={name}>
                  {name}
                </ToggleGroup.Item>
              ))}
            </ToggleGroup.Root>
          </section>
          <section>
            <Accordion.Root type="single" collapsible defaultValue="one" className="accordion">
              {["one", "two", "three"].map((id) => (
                <Accordion.Item key={id} value={id}>
                  <Accordion.Header className="header">
                    <Accordion.Trigger className="trigger" data-testid={id}>
                      Section {id}
                    </Accordion.Trigger>
                  </Accordion.Header>
                  <Accordion.Content className="content">
                    <p>The text of section {id} takes more than one line in a column of this width.</p>
                  </Accordion.Content>
                </Accordion.Item>
              ))}
            </Accordion.Root>
            <ContextMenu.Root>
              <ContextMenu.Trigger className="area" data-testid="area">Right click here</ContextMenu.Trigger>
              <ContextMenu.Portal>
                <ContextMenu.Content className="menu">
                  <ContextMenu.Item className="item">Back</ContextMenu.Item>
                  <ContextMenu.Item className="item">Forward</ContextMenu.Item>
                  <ContextMenu.Item className="item" onSelect={() => setToast(true)}>Notify</ContextMenu.Item>
                </ContextMenu.Content>
              </ContextMenu.Portal>
            </ContextMenu.Root>
          </section>
          <section>
            <ScrollArea.Root type="always" className="scrollarea" data-testid="scrollarea">
              <ScrollArea.Viewport className="viewport" data-testid="viewport">
                {Array.from({ length: 40 }, (_, index) => (
                  <div key={index} className="line">Line {index + 1} of a list with rows wider than its box</div>
                ))}
              </ScrollArea.Viewport>
              <ScrollArea.Scrollbar orientation="vertical" className="bar vertical" data-testid="bar">
                <ScrollArea.Thumb className="grip" data-testid="grip" />
              </ScrollArea.Scrollbar>
              <ScrollArea.Scrollbar orientation="horizontal" className="bar horizontal">
                <ScrollArea.Thumb className="grip" />
              </ScrollArea.Scrollbar>
              <ScrollArea.Corner />
            </ScrollArea.Root>
            <div className="row">
              <Tooltip.Root>
                <Tooltip.Trigger className="plain" data-testid="tip">Tip</Tooltip.Trigger>
                <Tooltip.Portal>
                  <Tooltip.Content className="tooltip" sideOffset={6}>
                    Saved a moment ago
                    <Tooltip.Arrow />
                  </Tooltip.Content>
                </Tooltip.Portal>
              </Tooltip.Root>
              <HoverCard.Root openDelay={0} closeDelay={0}>
                <HoverCard.Trigger href="#ada" className="link" data-testid="card">@ada</HoverCard.Trigger>
                <HoverCard.Portal>
                  <HoverCard.Content className="card" sideOffset={6} side="top">
                    Ada wrote the first program.
                    <HoverCard.Arrow />
                  </HoverCard.Content>
                </HoverCard.Portal>
              </HoverCard.Root>
            </div>
          </section>
        </form>
        <Toast.Root className="toast" open={toast} onOpenChange={setToast} data-testid="toast">
          <Toast.Title>Copied</Toast.Title>
          <Toast.Close className="plain">Close</Toast.Close>
        </Toast.Root>
        <Toast.Viewport className="toasts" />
      </Toast.Provider>
    </Tooltip.Provider>
  );
}
