select json_array(true, false, id = 3, active, active is true, val, code, stamp, bits, legacy, cast(tag as binary), convert(tag using latin1)) as doc from entries
