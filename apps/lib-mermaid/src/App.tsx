// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import mermaid from "mermaid";

const drawings = {
  flow: `flowchart LR
    A[Start] --> B{Is it?}
    B -->|Yes| C(OK)
    C --> D[(Store)]
    B -- No ----> E([End])
    subgraph box [A group]
      C
      D
    end
    click A call pick("A")
    style E fill:#fde68a,stroke:#b45309`,
  sequence: `sequenceDiagram
    participant Alice
    participant Bob
    Alice->>John: Hello John, how are you?
    loop HealthCheck
      John->>John: Fight against hypochondria
    end
    Note right of John: Rational thoughts<br/>prevail
    John-->>Alice: Great!
    John-)Bob: How about you?`,
  gantt: `gantt
    title A Gantt Diagram
    dateFormat YYYY-MM-DD
    section Section
    A task :a1, 2024-01-01, 30d
    Another task :after a1, 20d
    section Another
    Task in Another :2024-01-12, 12d
    another task :24d`,
  pie: `pie showData title Pets
    "Dogs" : 386
    "Cats" : 85
    "Rats" : 15`,
  class: `classDiagram
    Animal <|-- Duck
    Animal <|-- Fish
    Animal : +int age
    Animal : +isMammal()
    class Duck{
      +String beakColor
      +swim()
    }
    class Fish{
      -int sizeInFeet
      -canEat()
    }`,
  state: `stateDiagram-v2
    [*] --> Still
    Still --> [*]
    Still --> Moving
    Moving --> Still
    Moving --> Crash
    Crash --> [*]`,
  er: `erDiagram
    CUSTOMER ||--o{ ORDER : places
    ORDER ||--|{ LINE : contains
    CUSTOMER {
      string name
      int number
    }`,
};
type Name = keyof typeof drawings;

mermaid.initialize({ startOnLoad: false, securityLevel: "loose", fontFamily: "Sans", themeVariables: { fontFamily: "Sans" } });

export function App() {
  const [name, setName] = useState<Name>("flow");
  const [svg, setSvg] = useState("");
  const [picked, setPicked] = useState("none");
  useEffect(() => {
    Object.assign(window, { pick: setPicked });
    let stopped = false;
    void mermaid.render(`drawing-${name}`, drawings[name]).then(({ svg, bindFunctions }) => {
      if (stopped) return;
      setSvg(svg);
      requestAnimationFrame(() => bindFunctions?.(document.querySelector(".drawing")!));
    });
    return () => { stopped = true; };
  }, [name]);
  return (
    <main>
      <div className="tools">
        {(Object.keys(drawings) as Name[]).map((each) => (
          <button key={each} data-testid={each} aria-pressed={each === name} onClick={() => setName(each)}>{each}</button>
        ))}
        <output>{picked}</output>
      </div>
      <div className="drawing" data-name={name} dangerouslySetInnerHTML={{ __html: svg }} />
    </main>
  );
}
