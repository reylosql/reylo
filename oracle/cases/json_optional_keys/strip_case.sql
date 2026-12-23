select case when m.score > 0 then jsonb_strip_nulls(jsonb_build_object('bio', m.bio)) end as o, case when m.score > 0 then json_object('bio': m.bio absent on null) end as a from member m
