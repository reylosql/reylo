select distinct s.fact from events e cross join (select current_timestamp as fact from settings where id = 1) s
