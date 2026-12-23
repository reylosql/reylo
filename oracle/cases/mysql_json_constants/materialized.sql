select json_arrayagg(json_object('kind', d.kind, 'ok', d.ok, 'as', 'copy')) as docs from (select distinct 'card' as kind, true as ok from payment) d
