select json_object('id', bin_to_uuid(s.id), 'parent', bin_to_uuid(p.id)) as o from sessions s left join sessions p on p.id = s.parent
