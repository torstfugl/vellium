// SPDX-License-Identifier: MIT
import { useState } from "react";
import { CalendarDate } from "@internationalized/date";
import {
  Button,
  Calendar,
  CalendarCell,
  CalendarGrid,
  Cell,
  Checkbox,
  Column,
  ComboBox,
  DateInput,
  DatePicker,
  DateSegment,
  Dialog,
  Group,
  Heading,
  I18nProvider,
  Input,
  Label,
  ListBox,
  ListBoxItem,
  Menu,
  MenuItem,
  MenuTrigger,
  NumberField,
  Popover,
  Row,
  type SortDescriptor,
  Slider,
  SliderOutput,
  SliderThumb,
  SliderTrack,
  Table,
  TableBody,
  TableHeader,
  Tag,
  TagGroup,
  TagList,
  Tree,
  TreeItem,
  TreeItemContent,
} from "react-aria-components";

const fruits = ["Apple", "Apricot", "Banana", "Blueberry", "Cherry", "Grape", "Lemon", "Mango", "Orange", "Pear"];
const files = [
  { id: 1, name: "Games", kind: "Folder", size: 12 },
  { id: 2, name: "Program Files", kind: "Folder", size: 80 },
  { id: 3, name: "bootmgr", kind: "System file", size: 4 },
  { id: 4, name: "log.txt", kind: "Text", size: 31 },
];

function Files() {
  const [sort, setSort] = useState<SortDescriptor>({ column: "name", direction: "ascending" });
  const rows = [...files].sort((a, b) => {
    const key = sort.column as "name" | "size";
    const order = a[key] < b[key] ? -1 : 1;
    return sort.direction === "ascending" ? order : -order;
  });
  return (
    <Table aria-label="Files" selectionMode="multiple" sortDescriptor={sort} onSortChange={setSort} data-testid="table">
      <TableHeader>
        <Column><Checkbox slot="selection" /></Column>
        <Column id="name" isRowHeader allowsSorting>Name</Column>
        <Column id="kind">Kind</Column>
        <Column id="size" allowsSorting>Size</Column>
      </TableHeader>
      <TableBody items={rows}>
        {(file) => (
          <Row>
            <Cell><Checkbox slot="selection" /></Cell>
            <Cell>{file.name}</Cell>
            <Cell>{file.kind}</Cell>
            <Cell>{file.size}</Cell>
          </Row>
        )}
      </TableBody>
    </Table>
  );
}

function Branch({ name, children }: { name: string; children?: React.ReactNode }) {
  return (
    <TreeItem id={name} textValue={name}>
      <TreeItemContent>
        {({ isExpanded }) => (<><Button slot="chevron">{isExpanded ? "-" : "+"}</Button>{name}</>)}
      </TreeItemContent>
      {children}
    </TreeItem>
  );
}

export function App() {
  const [last, setLast] = useState("none");
  return (
    <I18nProvider locale="en-GB">
      <main>
        <ComboBox data-testid="combo">
          <Label>Fruit</Label>
          <Group><Input /><Button>v</Button></Group>
          <Popover><ListBox>{fruits.map((name) => <ListBoxItem key={name} id={name}>{name}</ListBoxItem>)}</ListBox></Popover>
        </ComboBox>
        <DatePicker data-testid="date" defaultValue={new CalendarDate(2024, 2, 27)}>
          <Label>Date</Label>
          <Group>
            <DateInput>{(segment) => <DateSegment segment={segment} />}</DateInput>
            <Button>open</Button>
          </Group>
          <Popover>
            <Dialog>
              <Calendar>
                <header className="head">
                  <Button slot="previous">&lt;</Button>
                  <Heading />
                  <Button slot="next">&gt;</Button>
                </header>
                <CalendarGrid>{(date) => <CalendarCell date={date} />}</CalendarGrid>
              </Calendar>
            </Dialog>
          </Popover>
        </DatePicker>
        <NumberField data-testid="number" defaultValue={1024} minValue={0} formatOptions={{ style: "currency", currency: "EUR" }}>
          <Label>Price</Label>
          <Group><Button slot="decrement">-</Button><Input /><Button slot="increment">+</Button></Group>
        </NumberField>
        <Slider data-testid="slider" defaultValue={[20, 60]}>
          <Label>Range</Label>
          <SliderOutput />
          <SliderTrack>
            <SliderThumb index={0} aria-label="From" />
            <SliderThumb index={1} aria-label="To" />
          </SliderTrack>
        </Slider>
        <TagGroup selectionMode="multiple" data-testid="tags">
          <Label>Tags</Label>
          <TagList>{["News", "Travel", "Gaming", "Shopping", "Food"].map((name) => <Tag key={name} id={name}>{name}</Tag>)}</TagList>
        </TagGroup>
        <div>
          <MenuTrigger>
            <Button data-testid="menu">Edit</Button>
            <Popover>
              <Menu onAction={(key) => setLast(String(key))}>
                {["Cut", "Copy", "Paste", "Replace"].map((name) => <MenuItem key={name} id={name}>{name}</MenuItem>)}
              </Menu>
            </Popover>
          </MenuTrigger>{" "}
          <output>{last}</output>
        </div>
        <div style={{ gridColumn: "1 / 3" }}><Files /></div>
        <Tree aria-label="Tree" selectionMode="single" defaultExpandedKeys={["Documents"]} data-testid="tree">
          <Branch name="Documents">
            <Branch name="Project"><Branch name="Weekly report" /></Branch>
            <Branch name="Notes" />
          </Branch>
          <Branch name="Photos"><Branch name="Image 1" /><Branch name="Image 2" /></Branch>
        </Tree>
      </main>
    </I18nProvider>
  );
}
