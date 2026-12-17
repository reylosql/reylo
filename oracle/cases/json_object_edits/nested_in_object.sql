select jsonb_build_object('info', to_jsonb(a) - 'qty' || jsonb_build_object('details', jsonb_build_object('star', a.id))) as doc from amounts a
