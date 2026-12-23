select array_remove(array_agg(d.doc), null)::int[] as docs, array_remove(array_agg(r.id), null)::int8[] as ids
from readings r cross join lateral unnest(r.docs) as d(doc) group by r.id
