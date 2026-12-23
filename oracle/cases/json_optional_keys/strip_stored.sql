select jsonb_build_object('doc', jsonb_strip_nulls(m.doc), 'meta', json_strip_nulls(p.meta)) as o from member m left join post p on p.member_id = m.id
