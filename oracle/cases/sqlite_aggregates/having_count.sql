select min(note) as low, max(qty) as top, sum(qty) as total, avg(qty) as mean, group_concat(note) as notes from lines having count(note) > 0
