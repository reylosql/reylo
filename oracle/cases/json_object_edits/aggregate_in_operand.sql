select to_jsonb(a) || jsonb_build_object('n', count(*)) as doc from amounts a group by a.id
