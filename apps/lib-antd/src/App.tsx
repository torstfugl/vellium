// SPDX-License-Identifier: MIT
import { useState } from "react";
import {
  Button,
  Cascader,
  Checkbox,
  ConfigProvider,
  DatePicker,
  Dropdown,
  Form,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Segmented,
  Select,
  Slider,
  Space,
  Switch,
  Table,
  Tabs,
  Tag,
  Tree,
  message,
} from "antd";
import dayjs from "dayjs";

const cities = ["Oslo", "Bergen", "Trondheim", "Molde", "Alta"];
const rows = Array.from({ length: 40 }, (_, key) => ({
  key,
  name: `${["Ada", "Blaise", "Carl", "Dorothy", "Edsger"][(key * 3) % 5]} ${key}`,
  age: 20 + ((key * 37) % 60),
  city: cities[(key * 7) % 5]!,
}));
const options = Array.from({ length: 200 }, (_, value) => ({ value, label: `Item ${value}` }));
const places = [
  { value: "no", label: "Norway", children: [{ value: "osl", label: "Oslo" }, { value: "bgo", label: "Bergen" }] },
  { value: "se", label: "Sweden", children: [{ value: "sto", label: "Stockholm" }] },
];
const files = [
  { key: "src", title: "src", children: [{ key: "app", title: "App.tsx" }, { key: "lib", title: "lib", children: [{ key: "a", title: "a.ts" }] }] },
  { key: "docs", title: "docs", children: [{ key: "readme", title: "readme.md" }] },
];

export function App() {
  const [open, setOpen] = useState(false);
  const [notes, holder] = message.useMessage({ duration: 0 });
  return (
    <ConfigProvider theme={{ token: { fontFamily: "Sans" } }} wave={{ disabled: true }}>
      {holder}
      <main>
        <Select data-testid="select" style={{ width: "100%" }} showSearch options={options} placeholder="Pick one" optionFilterProp="label" />
        <Select data-testid="tags" style={{ width: "100%" }} mode="multiple" options={cities.map((value) => ({ value }))} defaultValue={["Oslo"]} />
        <Space>
          <DatePicker data-testid="date" defaultValue={dayjs("2024-02-27")} />
          <Cascader data-testid="cascader" options={places} placeholder="Place" style={{ width: 150 }} />
        </Space>
        <div data-testid="slider"><Slider range defaultValue={[20, 50]} /></div>
        <Space>
          <InputNumber data-testid="number" min={0} max={10} step={0.5} defaultValue={3} style={{ width: 90 }} />
          <Switch data-testid="switch" />
          <Checkbox data-testid="check">Agree</Checkbox>
        </Space>
        <Space>
          <Button type="primary" data-testid="open" onClick={() => setOpen(true)}>Modal</Button>
          <Button data-testid="message" onClick={() => void notes.success("Saved the file")}>Message</Button>
          <Dropdown menu={{ items: [{ key: 1, label: "First" }, { key: 2, label: "More", children: [{ key: 3, label: "Deep" }] }] }} trigger={["click"]}>
            <Button data-testid="dropdown">More</Button>
          </Dropdown>
          <Popconfirm title="Delete it?" description="It does not come back."><Button danger data-testid="delete">Delete</Button></Popconfirm>
        </Space>
        <Table
          className="wide"
          size="small"
          rowSelection={{}}
          dataSource={rows}
          scroll={{ y: 210 }}
          pagination={{ pageSize: 10, showSizeChanger: false }}
          columns={[
            { title: "Name", dataIndex: "name", sorter: (a, b) => a.name.localeCompare(b.name) },
            { title: "Age", dataIndex: "age", width: 80, sorter: (a, b) => a.age - b.age },
            {
              title: "City",
              dataIndex: "city",
              width: 120,
              filters: cities.map((value) => ({ value, text: value })),
              onFilter: (value, row) => row.city === value,
              render: (city: string) => <Tag color="blue">{city}</Tag>,
            },
          ]}
        />
        <div>
          <Tree data-testid="tree" checkable treeData={files} />
          <Segmented options={["Day", "Week", "Month"]} />
          <Tabs items={["One", "Two", "Three"].map((key) => ({ key, label: `Tab ${key}`, children: `The ${key} panel` }))} />
          <Form initialValues={{ mail: "" }}>
            <Form.Item name="mail" label="Mail" rules={[{ required: true, message: "Give a mail" }]}><Input data-testid="mail" allowClear /></Form.Item>
            <Button htmlType="submit" data-testid="submit">Send</Button>
          </Form>
        </div>
      </main>
      <Modal title="A question" open={open} onOk={() => setOpen(false)} onCancel={() => setOpen(false)}>
        <Input data-testid="answer" placeholder="Answer" />
      </Modal>
    </ConfigProvider>
  );
}
