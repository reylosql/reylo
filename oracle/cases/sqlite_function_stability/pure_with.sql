with s as (select if(stamp is null, 1, 2) as fact from settings where id = 1) select distinct s.fact from events e cross join s
