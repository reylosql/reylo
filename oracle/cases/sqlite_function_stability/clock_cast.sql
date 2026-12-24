select distinct s.fact from events e cross join (select cast(julianday('now') as text) as fact from settings where id = 1) s
