select n, (select bin_to_uuid(p.id) from sessions p where p.id = s.parent) as parent from sessions s
