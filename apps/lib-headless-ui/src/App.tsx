// SPDX-License-Identifier: MIT
import { useState } from "react";
import {
  Checkbox,
  Combobox,
  ComboboxButton,
  ComboboxInput,
  ComboboxOption,
  ComboboxOptions,
  Description,
  Dialog,
  DialogBackdrop,
  DialogPanel,
  DialogTitle,
  Disclosure,
  DisclosureButton,
  DisclosurePanel,
  Field,
  Label,
  Listbox,
  ListboxButton,
  ListboxOption,
  ListboxOptions,
  Menu,
  MenuButton,
  MenuItem,
  MenuItems,
  Popover,
  PopoverButton,
  PopoverPanel,
  Radio,
  RadioGroup,
  Switch,
  Tab,
  TabGroup,
  TabList,
  TabPanel,
  TabPanels,
  Textarea,
} from "@headlessui/react";

const people = ["Ada Lovelace", "Blaise Pascal", "Carl Gauss", "Dorothy Vaughan", "Edsger Dijkstra", "Frances Allen", "Grace Hopper", "Haskell Curry", "Ida Rhodes", "John Backus"];
const plans = ["Hobby", "Startup", "Company"];

export function App() {
  const [person, setPerson] = useState(people[1]!);
  const [picked, setPicked] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [plan, setPlan] = useState(plans[0]!);
  const [on, setOn] = useState(false);
  const [agreed, setAgreed] = useState(false);
  const [open, setOpen] = useState(false);
  const [last, setLast] = useState("none");
  const found = people.filter((name) => name.toLowerCase().includes(query.toLowerCase()));
  return (
    <main>
      <div>
        <Menu>
          <MenuButton data-testid="menu">Options</MenuButton>
          <MenuItems anchor={{ to: "bottom start", gap: 6 }} className="box menu">
            {["Edit", "Duplicate", "Archive", "Move", "Delete"].map((name) => (
              <MenuItem key={name} disabled={name === "Archive"}>
                <a className="item" onClick={() => setLast(name)}>
                  {name}
                  <kbd>{name[0]}</kbd>
                </a>
              </MenuItem>
            ))}
          </MenuItems>
        </Menu>{" "}
        <output data-testid="last">{last}</output>
      </div>
      <Listbox value={person} onChange={setPerson}>
        <ListboxButton className="wide" data-testid="listbox">{person}</ListboxButton>
        <ListboxOptions anchor={{ to: "bottom", gap: 4 }} className="box list">
          {people.map((name) => (
            <ListboxOption key={name} value={name} className="item">{name}</ListboxOption>
          ))}
        </ListboxOptions>
      </Listbox>
      <Combobox value={picked} onChange={setPicked} onClose={() => setQuery("")}>
        <div className="combo">
          <ComboboxInput
            data-testid="combo"
            aria-label="Person"
            placeholder="Find a person"
            displayValue={(name: string | null) => name ?? ""}
            onChange={(event) => setQuery(event.target.value)}
          />
          <ComboboxButton data-testid="combo-button">v</ComboboxButton>
        </div>
        <ComboboxOptions anchor={{ to: "bottom start", gap: 4 }} className="box options">
          {found.map((name) => (
            <ComboboxOption key={name} value={name} className="item">{name}</ComboboxOption>
          ))}
        </ComboboxOptions>
      </Combobox>
      <Field>
        <Label>Alerts</Label>{" "}
        <Switch checked={on} onChange={setOn} className="switch" data-testid="switch"><span /></Switch>
        <br />
        <Checkbox checked={agreed} onChange={setAgreed} className="check" data-testid="check" /> Agree
      </Field>
      <RadioGroup value={plan} onChange={setPlan} aria-label="Plan" data-testid="plans">
        {plans.map((name) => (
          <Radio key={name} value={name} className="plan" data-testid={name}>
            <span>{name}</span>
            <span>{name.length} seats</span>
          </Radio>
        ))}
      </RadioGroup>
      <TabGroup>
        <TabList className="tabs">
          <Tab data-testid="tab-1">One</Tab>
          <Tab disabled>Two</Tab>
          <Tab data-testid="tab-3">Three</Tab>
        </TabList>
        <TabPanels className="box">
          <TabPanel>The first panel</TabPanel>
          <TabPanel>The second panel</TabPanel>
          <TabPanel>The third panel has a longer text that takes two lines or more</TabPanel>
        </TabPanels>
      </TabGroup>
      <div>
        <Disclosure>
          <DisclosureButton data-testid="disclosure">Is there a trial?</DisclosureButton>
          <DisclosurePanel className="box">Yes, for thirty days, and nobody asks for a card.</DisclosurePanel>
        </Disclosure>
      </div>
      <Popover>
        <PopoverButton data-testid="popover">Solutions</PopoverButton>
        <PopoverPanel anchor={{ to: "top start", gap: 8 }} className="box menu">
          <a className="item" href="#a">Insights</a>
          <a className="item" href="#b">Automations</a>
          <a className="item" href="#c">Reports</a>
        </PopoverPanel>
      </Popover>
      <div>
        <button data-testid="open" onClick={() => setOpen(true)}>Open dialog</button>
        <Dialog open={open} onClose={setOpen}>
          <DialogBackdrop transition className="backdrop" />
          <div className="stage">
            <DialogPanel transition className="dialog">
              <DialogTitle>Deactivate</DialogTitle>
              <Description>This closes the account.</Description>
              <Field>
                <Label>Why?</Label>
                <input data-testid="why" autoFocus />
              </Field>
              <button data-testid="cancel" onClick={() => setOpen(false)}>Cancel</button>{" "}
              <button onClick={() => setOpen(false)}>Deactivate</button>
            </DialogPanel>
          </div>
        </Dialog>
      </div>
      <Textarea className="text" data-testid="text" defaultValue={"Some notes\nin two lines"} />
    </main>
  );
}
