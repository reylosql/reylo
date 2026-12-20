select jsonb_build_object('n', count(*)) || jsonb_build_object('total', sum(a.cost)) as doc from amounts a
