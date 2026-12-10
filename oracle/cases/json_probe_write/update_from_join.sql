update docs set a = docs.a from other o join other f on f.a = o.a where docs.id = o.id returning jsonb_build_object('x', f.a, 'y', docs.d) as j
