select doc->'$.kind' as kind, doc->'$.customer' as customer, doc->'$.customer.plan' as plan, doc->'$.cost' as cost, doc->'$.visible' as visible from tickets
