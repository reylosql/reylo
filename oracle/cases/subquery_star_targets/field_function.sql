select jsonb_build_object('t', (select f.* from first_title() f), 'n', (select g.* from generate_series(1, 1) g)) as doc
