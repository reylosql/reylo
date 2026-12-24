select distinct a.shift from events e join (select v.id, s.shift from settings v left join settings s on s.id = v.id and s.stamp < datetime('now')) a where a.id = 2 and e.id <= 12
