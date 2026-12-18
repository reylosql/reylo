select o.id, json_array(select jsonb_build_object('tag', h.tag, 'cost', h.cost)) as docs from owners o left join holdings h on h.owner_id = o.id
