select distinct s.fact from events e cross join (select unhex(banner) as fact from settings where id = 1) s
