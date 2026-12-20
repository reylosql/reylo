select min(note) as low, max(note) filter (where qty > 1) as high from lines having count(note) filter (where qty > 1) > 0
