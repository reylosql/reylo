select coalesce((select json_object('v', b.id) from entries b where b.id = e.id + 1), e.val) as doc from entries e
