select json_array(select jsonb_build_object('owner', x.name, 'tag', h.tag) from owners x left join holdings h on h.owner_id = x.id order by x.id) as docs
