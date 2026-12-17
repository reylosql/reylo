update tw set qty = null from t2 where t2.id = tw.id returning jsonb_build_object('q', tw.qty, 'o', t2.v, 'oa', t2.v + 0) as doc
