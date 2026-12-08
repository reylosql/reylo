select initiator_id, count(*) as n from interceptions group by initiator_id, rollup (model)
