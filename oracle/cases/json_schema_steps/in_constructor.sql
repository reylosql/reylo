select jsonb_build_object('kind', doc #>> '{data,0,kind}', 'cell', doc['grid'][0][0], 'last', doc -> 'tuple' ->> -1) as o from docs
