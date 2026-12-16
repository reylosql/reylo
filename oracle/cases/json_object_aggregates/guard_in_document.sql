select bucket, jsonb_build_object('k', coalesce(jsonb_object_agg(tag, cost), '"x"')) as other_default from items group by bucket
