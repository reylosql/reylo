select l.doc, l.n from amounts a, lateral (select jsonb_build_object('edited', jsonb_build_object('k', generate_series(1, 2)) - 'x') as doc, generate_series(1, 3) as n) l
