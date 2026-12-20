update payments p set label = case when p.label is null then 'none' else p.label end returning label
