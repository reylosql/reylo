select e.note from events e join (select id from settings where stamp < datetime('now') order by id desc limit 1) s on s.id = e.id limit 1
