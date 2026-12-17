select true as t, json_object('k', true) as o from posts p group by t with rollup
