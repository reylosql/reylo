select tag, jsonb_agg(case when ok then jsonb_build_object('id', id) else jsonb_build_array(note) end) as docs from item group by tag
