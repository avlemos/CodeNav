package com.example.moduleb;

import com.example.modulea.ModuleAService;

/**
 * Service in module B that depends on module A.
 */
public class ModuleBService {
    private final ModuleAService moduleAService;
    
    /**
     * Constructor for ModuleBService.
     * @param moduleAService the module A service
     */
    public ModuleBService(ModuleAService moduleAService) {
        this.moduleAService = moduleAService;
    }
    
    /**
     * Processes data using module A service.
     * @param input the input data
     * @return the processed data
     */
    public String process(String input) {
        return moduleAService.process(input);
    }
}
