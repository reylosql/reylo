update docs set a = docs.a from docs d2 left join other q on q.a = d2.d where d2.id = docs.id returning (select jsonb_build_object('q', to_jsonb(q)) from other e limit 1) as j
