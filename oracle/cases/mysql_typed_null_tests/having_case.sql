select json_arrayagg(id) as ids, max(n) as top from posts where id < 0 having second(case when count(*) >= 0 then cast(max(n) as double) end) is not null
