select distinct x.n from events e join (select shift, count(*) as n from settings where shift = '+2 minutes' and stamp < datetime('now', shift) group by shift) x where e.id <= 12
