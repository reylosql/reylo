select doc->>'$.maybe' as maybe_text, doc->'$.maybe' as maybe, doc->>'$.digits' as digits_text, doc->>'$.cost' as cost_text, doc->>'$.customer' as customer_text from tickets
