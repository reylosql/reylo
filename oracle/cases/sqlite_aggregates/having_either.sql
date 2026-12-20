select min(note) as low, min(qty) as least from lines having count(note) > 0 or count(*) > 1
