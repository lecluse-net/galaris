jsonb_build_object(
    'id',d.id,'mechanism',d.mechanism,'revision',d.revision,
    'name',d.name,'purpose',d.purpose,'parameters',d.parameters,
    'configuration',d.configuration,'prompt_suffix',d.prompt_suffix
)
