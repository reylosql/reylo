select s.fact, count(*) as n from events e cross join (select strftime('%f', 'now', shift) as fact from settings where id = 1) s group by s.fact
