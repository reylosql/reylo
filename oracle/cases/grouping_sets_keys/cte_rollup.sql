with s as (select initiator_id as user_id, count(*)::bigint as n from interceptions group by rollup (initiator_id)) select s.n, s.user_id, s.user_id::text as t from s
