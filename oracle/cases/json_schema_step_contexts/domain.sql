select d -> 'data' -> 0 as first, d['data'][0] as sub_first, jsonb_extract_path(d, 'data', '-1') as fn_last, d #>> '{data,1}' as second from dom
