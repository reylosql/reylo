select d.name from (select id, kind, name from tb) d join ta on ta.id = d.id where d.kind = 'service'
