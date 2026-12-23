select jsonb_agg(case when ok then jsonb_build_object('id', id) else jsonb_build_object('tag', tag, 'cost', cost) end order by id) as docs from item
