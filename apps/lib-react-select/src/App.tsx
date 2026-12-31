// SPDX-License-Identifier: MIT
import { useState } from "react";
import { useCombobox, useMultipleSelection, useSelect } from "downshift";
import Select from "react-select";
import AsyncSelect from "react-select/async";
import CreatableSelect from "react-select/creatable";

const flavours = ["Vanilla", "Chocolate", "Strawberry", "Salted caramel", "Coconut", "Mint", "Pistachio", "Lemon", "Mango", "Coffee"].map((label) => ({ value: label.toLowerCase(), label }));
const groups = [
  { label: "Warm", options: ["Red", "Orange", "Yellow"].map((label) => ({ value: label, label })) },
  { label: "Cold", options: ["Blue", "Green"].map((label) => ({ value: label, label, isDisabled: label === "Green" })) },
];
const books = ["Emma", "Dracula", "Ulysses", "Dubliners", "Persuasion", "Middlemarch", "Moby Dick", "Walden"];

function Books() {
  const [items, setItems] = useState(books);
  const box = useCombobox({
    items,
    onInputValueChange: ({ inputValue }) => setItems(books.filter((name) => name.toLowerCase().includes(inputValue.toLowerCase()))),
  });
  return (
    <div className="field">
      <label {...box.getLabelProps()}>Book</label>
      <input {...box.getInputProps()} data-testid="book" />
      <ul {...box.getMenuProps()}>
        {box.isOpen && items.map((item, index) => (
          <li key={item} data-on={box.highlightedIndex === index} {...box.getItemProps({ item, index })}>{item}</li>
        ))}
      </ul>
    </div>
  );
}

function Sizes() {
  const items = ["Small", "Medium", "Large", "Huge"];
  const box = useSelect({ items });
  return (
    <div className="field">
      <label {...box.getLabelProps()}>Size</label>
      <button type="button" {...box.getToggleButtonProps()} data-testid="size">{box.selectedItem ?? "Pick a size"}</button>
      <ul {...box.getMenuProps()}>
        {box.isOpen && items.map((item, index) => (
          <li key={item} data-on={box.highlightedIndex === index} {...box.getItemProps({ item, index })}>{item}</li>
        ))}
      </ul>
    </div>
  );
}

function Chips() {
  const many = useMultipleSelection({ initialSelectedItems: ["Red", "Green", "Blue"] });
  return (
    <div className="chips">
      {many.selectedItems.map((selectedItem, index) => (
        <span key={selectedItem} data-testid={selectedItem} {...many.getSelectedItemProps({ selectedItem, index })}>{selectedItem}</span>
      ))}
      <input {...many.getDropdownProps()} data-testid="chips" size={6} />
    </div>
  );
}

const later = (text: string) =>
  new Promise<typeof flavours>((done) => setTimeout(() => done(flavours.filter(({ value }) => value.includes(text.toLowerCase()))), 60));

export function App() {
  return (
    <main>
      <Select inputId="one" instanceId="one" options={flavours} defaultValue={flavours[2]} isClearable />
      <Select inputId="many" instanceId="many" options={flavours} isMulti defaultValue={[flavours[1]!, flavours[3]!]} closeMenuOnSelect={false} />
      <Select inputId="group" instanceId="group" options={groups} placeholder="Colour" menuPortalTarget={document.body} />
      <CreatableSelect inputId="new" instanceId="new" options={flavours.slice(0, 3)} isMulti />
      <AsyncSelect inputId="async" instanceId="async" loadOptions={later} />
      <Sizes />
      <Books />
      <Chips />
    </main>
  );
}
