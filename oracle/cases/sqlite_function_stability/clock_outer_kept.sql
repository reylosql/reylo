select e.note, a.shift from (select v.id, s.shift from settings v left join settings s on s.id = v.id and s.stamp < datetime('now')) a join events e on e.id = a.id where a.id = :id
