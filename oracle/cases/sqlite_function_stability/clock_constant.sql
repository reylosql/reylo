select distinct s.t from events e left join (select strftime('%f', 'now') as t from settings where id = 1) s on 1
