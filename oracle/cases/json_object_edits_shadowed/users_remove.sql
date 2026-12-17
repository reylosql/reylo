select jsonb_build_object('k', a.tag, 'n', a.tag) - 'n' as doc from amounts a
