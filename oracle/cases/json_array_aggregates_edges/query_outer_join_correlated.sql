select o.id, json_array(select jsonb_build_object('tag', h.tag, 'n', x.name) from owners x where x.id = o.id) as docs from owners o left join holdings h on h.owner_id = o.id
