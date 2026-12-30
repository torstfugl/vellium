// SPDX-License-Identifier: MIT
import { useState } from "react";
import { Combobox } from "@base-ui/react/combobox";
import { Dialog } from "@base-ui/react/dialog";
import { Field } from "@base-ui/react/field";
import { Form } from "@base-ui/react/form";
import { Menu } from "@base-ui/react/menu";
import { NumberField } from "@base-ui/react/number-field";
import { Popover } from "@base-ui/react/popover";
import { Progress } from "@base-ui/react/progress";
import { Select } from "@base-ui/react/select";
import { Slider } from "@base-ui/react/slider";
import { Tabs } from "@base-ui/react/tabs";
import { Toolbar } from "@base-ui/react/toolbar";

const countries = ["Austria", "Belgium", "Canada", "Denmark", "Estonia", "Finland", "Germany", "Hungary", "Iceland", "Japan", "Kenya", "Latvia", "Norway", "Sweden"];

export function App() {
  const [value, setValue] = useState(30);
  const [sent, setSent] = useState("");
  return (
    <main>
      <section>
        <Combobox.Root items={countries} name="country">
          <Combobox.Input className="input" placeholder="Country" data-testid="combobox" />
          <Combobox.Portal>
            <Combobox.Positioner sideOffset={4}>
              <Combobox.Popup className="popup">
                <Combobox.Empty className="none">No countries</Combobox.Empty>
                <Combobox.List>
                  {(item: string) => <Combobox.Item key={item} value={item} className="item">{item}</Combobox.Item>}
                </Combobox.List>
              </Combobox.Popup>
            </Combobox.Positioner>
          </Combobox.Portal>
        </Combobox.Root>
        <Select.Root items={[{ value: "a", label: "Small" }, { value: "b", label: "Medium" }, { value: "c", label: "Large" }]} defaultValue="b">
          <Select.Trigger className="input" data-testid="select" aria-label="Size"><Select.Value /></Select.Trigger>
          <Select.Portal>
            <Select.Positioner>
              <Select.Popup className="popup">
                {[["a", "Small"], ["b", "Medium"], ["c", "Large"]].map(([key, label]) => (
                  <Select.Item key={key} value={key} className="item"><Select.ItemText>{label}</Select.ItemText></Select.Item>
                ))}
              </Select.Popup>
            </Select.Positioner>
          </Select.Portal>
        </Select.Root>
        <NumberField.Root defaultValue={5} min={0} max={20} name="count">
          <NumberField.Group className="row">
            <NumberField.Decrement className="button" data-testid="less">-</NumberField.Decrement>
            <NumberField.Input className="input number" data-testid="number" aria-label="Count" />
            <NumberField.Increment className="button" data-testid="more">+</NumberField.Increment>
          </NumberField.Group>
        </NumberField.Root>
        <Slider.Root value={value} onValueChange={(next) => setValue(next as number)}>
          <Slider.Control className="control" data-testid="slider">
            <Slider.Track className="track">
              <Slider.Indicator className="range" />
              <Slider.Thumb className="thumb" aria-label="Volume" />
            </Slider.Track>
          </Slider.Control>
        </Slider.Root>
        <Progress.Root value={value} aria-label="Progress"><Progress.Track className="track"><Progress.Indicator className="range" /></Progress.Track></Progress.Root>
        <output data-testid="value">{value}</output>
      </section>
      <section>
        <Tabs.Root defaultValue="one">
          <Tabs.List className="tabs">
            {["one", "two", "three"].map((id) => <Tabs.Tab key={id} value={id} className="tab" data-testid={`tab-${id}`}>Tab {id}</Tabs.Tab>)}
            <Tabs.Indicator className="indicator" />
          </Tabs.List>
          {["one", "two", "three"].map((id) => <Tabs.Panel key={id} value={id}>Panel {id}</Tabs.Panel>)}
        </Tabs.Root>
        <Form className="form" onSubmit={(event) => { event.preventDefault(); setSent(String(new FormData(event.currentTarget).get("mail"))); }}>
          <Field.Root name="mail">
            <Field.Label>Mail</Field.Label>
            <Field.Control type="email" required className="input" data-testid="mail" />
            <Field.Error match="valueMissing" className="error">Enter an address</Field.Error>
            <Field.Error match="typeMismatch" className="error">Not an address</Field.Error>
          </Field.Root>
          <button className="button" data-testid="send">Send</button> <output data-testid="sent">{sent}</output>
        </Form>
        <Toolbar.Root className="row">
          <Toolbar.Button className="button" data-testid="cut">Cut</Toolbar.Button>
          <Toolbar.Button className="button">Copy</Toolbar.Button>
          <Toolbar.Input className="input number" defaultValue="12" aria-label="Font size" />
          <Toolbar.Button className="button">Paste</Toolbar.Button>
        </Toolbar.Root>
      </section>
      <section>
        <Menu.Root>
          <Menu.Trigger className="button" data-testid="menu">Menu</Menu.Trigger>
          <Menu.Portal>
            <Menu.Positioner sideOffset={4} align="start">
              <Menu.Popup className="popup">
                <Menu.Item className="item">Rename</Menu.Item>
                <Menu.SubmenuRoot>
                  <Menu.SubmenuTrigger className="item">Move to</Menu.SubmenuTrigger>
                  <Menu.Portal>
                    <Menu.Positioner>
                      <Menu.Popup className="popup">
                        <Menu.Item className="item">Archive</Menu.Item>
                        <Menu.Item className="item">Trash</Menu.Item>
                      </Menu.Popup>
                    </Menu.Positioner>
                  </Menu.Portal>
                </Menu.SubmenuRoot>
                <Menu.Item className="item">Delete</Menu.Item>
              </Menu.Popup>
            </Menu.Positioner>
          </Menu.Portal>
        </Menu.Root>
        <Popover.Root>
          <Popover.Trigger className="button" data-testid="popover">Popover</Popover.Trigger>
          <Popover.Portal>
            <Popover.Positioner sideOffset={10} side="left">
              <Popover.Popup className="popup box">
                <Popover.Arrow className="tip" />
                <Popover.Title className="title">Title</Popover.Title>
                <Popover.Description>Some words about it.</Popover.Description>
                <Popover.Close className="button">Close</Popover.Close>
              </Popover.Popup>
            </Popover.Positioner>
          </Popover.Portal>
        </Popover.Root>
        <Dialog.Root>
          <Dialog.Trigger className="button" data-testid="dialog">Dialog</Dialog.Trigger>
          <Dialog.Portal>
            <Dialog.Backdrop className="backdrop" />
            <Dialog.Popup className="popup dialog">
              <Dialog.Title className="title">Delete the file?</Dialog.Title>
              <input className="input" aria-label="Reason" />
              <div className="row"><Dialog.Close className="button">Cancel</Dialog.Close><Dialog.Close className="button">Delete</Dialog.Close></div>
            </Dialog.Popup>
          </Dialog.Portal>
        </Dialog.Root>
      </section>
    </main>
  );
}
