insert into lists (tags, maybe) select '[]', cast(:first as json) union all select '[]', cast(:second as json)
