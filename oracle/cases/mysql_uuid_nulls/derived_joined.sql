select s.n, d.id from sessions s left join (select id as raw, bin_to_uuid(id) as id from sessions) d on d.raw = s.parent
