update docs set a = a returning (select jsonb_build_object('x', docs.d || count(*)::text) from other e join other f on f.a = docs.d) as j
