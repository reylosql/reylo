select distinct s.fact from events e cross join (select fact from (select unistr(banner) as fact from settings where id = 1)) s
