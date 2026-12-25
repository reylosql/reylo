select p.*, bin_to_uuid(p.id) as uuid from sessions s left join sessions p on p.id = s.parent
