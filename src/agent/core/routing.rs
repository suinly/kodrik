use super::*;

impl Agent {
    pub(crate) fn with_model_routing(mut self, smart: Option<Arc<DynProvider>>) -> Self {
        self.model_routing
            .get_or_insert_with(Default::default)
            .smart = smart;
        self.with_model_selection_tool()
    }

    pub(crate) fn with_additional_model_roles(
        mut self,
        deep: Option<Arc<DynProvider>>,
        vision: Option<Arc<DynProvider>>,
    ) -> Self {
        let routing = self.model_routing.get_or_insert_with(Default::default);
        routing.deep = deep;
        routing.vision = vision;
        self.with_model_selection_tool()
    }

    pub(crate) fn with_smart_default(mut self, smart_default: bool) -> Self {
        self.smart_default = smart_default;
        self.with_model_selection_tool()
    }

    fn with_model_selection_tool(mut self) -> Self {
        if let Some(roles) = self.model_roles().filter(|roles| roles.len() > 1) {
            let default = self.default_tier().name();
            self.tools = self
                .tools
                .register(Arc::new(SelectModel { roles, default }));
        } else if self.tools.contains("select_model") {
            self.tools = self.tools.without(&["select_model"]);
        }
        self
    }

    pub(in crate::agent) fn model_roles(&self) -> Option<Vec<String>> {
        self.model_routing.as_ref().map(|_| {
            ModelTier::ALL
                .into_iter()
                .filter(|tier| self.provider_for_tier(*tier).is_some())
                .map(|tier| tier.name().to_owned())
                .collect()
        })
    }

    pub(in crate::agent) fn default_tier(&self) -> ModelTier {
        if self.smart_default && self.provider_for_tier(ModelTier::Smart).is_some() {
            ModelTier::Smart
        } else {
            ModelTier::Fast
        }
    }

    pub(super) fn default_provider(&self) -> &Arc<DynProvider> {
        self.provider_for_tier(self.default_tier())
            .unwrap_or(&self.llm)
    }

    pub(super) fn provider_for_tier(&self, tier: ModelTier) -> Option<&Arc<DynProvider>> {
        let routing = self.model_routing.as_ref()?;
        match tier {
            ModelTier::Fast => Some(&self.llm),
            ModelTier::Smart => routing.smart.as_ref(),
            ModelTier::Deep => routing.deep.as_ref(),
            ModelTier::Vision => routing.vision.as_ref(),
        }
    }

    pub(in crate::agent) fn provider_for(
        &self,
        model: Option<&str>,
    ) -> anyhow::Result<Arc<DynProvider>> {
        match model {
            None | Some("auto") => Ok(self.default_provider().clone()),
            Some(model) => match ModelTier::from_name(model) {
                Some(tier) => self
                    .provider_for_tier(tier)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("Model role {model} is not configured")),
                None => self
                    .provider_for_tier(ModelTier::Smart)
                    .unwrap_or(&self.llm)
                    .with_model(model),
            },
        }
    }
}
