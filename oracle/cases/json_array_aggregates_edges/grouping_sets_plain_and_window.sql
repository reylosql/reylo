select i.tag, json_arrayagg(i.tag) as plain, json_arrayagg(i.tag null on null) over () as windowed from items i group by cube (i.tag)
