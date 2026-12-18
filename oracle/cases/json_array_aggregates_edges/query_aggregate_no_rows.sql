select json_array(select jsonb_build_object('m', max(h.tag), 'n', count(*)) from holdings h where h.tag is not null and h.id < 0) as docs
