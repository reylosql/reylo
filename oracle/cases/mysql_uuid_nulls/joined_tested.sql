select bin_to_uuid(s.id) as id, bin_to_uuid(p.id) as parent from sessions s left join sessions p on p.id = s.parent where p.n > 0
