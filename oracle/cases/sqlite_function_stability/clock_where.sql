with live as (select id from settings where id = :id and stamp < datetime('now')) select e.note from events e join live on live.id = e.id
