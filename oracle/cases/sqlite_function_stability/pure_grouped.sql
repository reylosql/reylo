select s.fact, count(*) as n from events e cross join (select json_error_position(stamp) as fact from settings where id = 1) s group by s.fact
