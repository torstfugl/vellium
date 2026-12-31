// SPDX-License-Identifier: MIT
import { useState } from "react";
import Autocomplete from "@mui/material/Autocomplete";
import Button from "@mui/material/Button";
import Checkbox from "@mui/material/Checkbox";
import Dialog from "@mui/material/Dialog";
import DialogActions from "@mui/material/DialogActions";
import DialogContent from "@mui/material/DialogContent";
import DialogTitle from "@mui/material/DialogTitle";
import FormControlLabel from "@mui/material/FormControlLabel";
import MenuItem from "@mui/material/MenuItem";
import Slider from "@mui/material/Slider";
import Switch from "@mui/material/Switch";
import TextField from "@mui/material/TextField";
import { ThemeProvider, createTheme } from "@mui/material/styles";
import { DataGrid } from "@mui/x-data-grid";
import { AdapterDayjs } from "@mui/x-date-pickers/AdapterDayjs";
import { DatePicker } from "@mui/x-date-pickers/DatePicker";
import { LocalizationProvider } from "@mui/x-date-pickers/LocalizationProvider";
import dayjs from "dayjs";

const theme = createTheme({ typography: { fontFamily: "Sans" } });
const films = ["Alien", "Amadeus", "Brazil", "Casablanca", "Fargo", "Gravity", "Heat", "Memento", "Metropolis", "Psycho", "Solaris", "Vertigo"];
const rows = Array.from({ length: 200 }, (_, id) => ({
  id,
  first: ["Jon", "Cersei", "Jaime", "Arya", "Daenerys"][id % 5],
  last: ["Snow", "Lannister", "Stark"][(id * 2) % 3],
  age: 11 + ((id * 17) % 70),
  joined: id % 3 === 0,
}));

export function App() {
  const [open, setOpen] = useState(false);
  const [size, setSize] = useState("m");
  return (
    <ThemeProvider theme={theme}>
      <LocalizationProvider dateAdapter={AdapterDayjs}>
        <main>
          <Autocomplete data-testid="films" size="small" options={films} renderInput={(props) => <TextField {...props} label="Film" />} />
          <TextField data-testid="size" size="small" select label="Size" value={size} onChange={(event) => setSize(event.target.value)}>
            {["s", "m", "l", "xl"].map((name) => <MenuItem key={name} value={name}>{name.toUpperCase()}</MenuItem>)}
          </TextField>
          <DatePicker label="Date" defaultValue={dayjs("2024-02-27")} slotProps={{ textField: { size: "small" } }} />
          <Slider data-testid="slider" defaultValue={30} step={10} marks valueLabelDisplay="auto" aria-label="Volume" />
          <div>
            <Switch data-testid="switch" slotProps={{ input: { "aria-label": "Wifi" } }} />
            <FormControlLabel data-testid="check" control={<Checkbox defaultChecked />} label="Agree" />
          </div>
          <div>
            <Button variant="contained" data-testid="open" onClick={() => setOpen(true)}>Open</Button>{" "}
            <Button variant="outlined" data-testid="plain">Plain</Button>
          </div>
          <div className="wide">
            <DataGrid
              rows={rows}
              checkboxSelection
              density="compact"
              columns={[
                { field: "id", headerName: "ID", width: 60 },
                { field: "first", headerName: "First name", width: 140, editable: true },
                { field: "last", headerName: "Last name", width: 140 },
                { field: "age", headerName: "Age", type: "number", width: 90, editable: true },
                { field: "joined", headerName: "Joined", type: "boolean", width: 90 },
                { field: "full", headerName: "Full name", width: 260, valueGetter: (_, row) => `${row.first} ${row.last}` },
              ]}
              initialState={{ pagination: { paginationModel: { pageSize: 50 } } }}
              pageSizeOptions={[25, 50]}
            />
          </div>
        </main>
        <Dialog open={open} onClose={() => setOpen(false)}>
          <DialogTitle>Subscribe</DialogTitle>
          <DialogContent>
            <TextField autoFocus margin="dense" label="Mail" fullWidth variant="standard" data-testid="mail" />
          </DialogContent>
          <DialogActions><Button data-testid="close" onClick={() => setOpen(false)}>Close</Button></DialogActions>
        </Dialog>
      </LocalizationProvider>
    </ThemeProvider>
  );
}
