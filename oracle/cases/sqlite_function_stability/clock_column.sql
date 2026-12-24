select distinct s.fact from events e cross join (select unixepoch(stamp, 'subsec') as fact from settings where id = 1) s
