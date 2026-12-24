select distinct s.fact from events e cross join (select strftime('%f', 'now', shift) as fact from settings where id = 1) s
