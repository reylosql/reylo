select initiator_id, count(*)::bigint as n from interceptions group by grouping sets ((initiator_id), (initiator_id, model))
