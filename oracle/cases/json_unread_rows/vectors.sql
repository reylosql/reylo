select jsonb_build_object('keys', '1 2'::int2vector, 'types', '23 25'::oidvector, 'tid', '(0,1)'::tid) as doc, to_json('1 2'::int2vector) as alone
